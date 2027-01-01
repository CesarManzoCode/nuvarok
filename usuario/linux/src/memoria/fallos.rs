//! Fallos de página que el núcleo no resuelve solo: la pila que crece, la
//! primera escritura en una copia privada de un archivo, un archivo que creció
//! después de mapearlo y las páginas que alternan entre escribir y ejecutar.

use alloc::sync::Arc;

use biblioteca as nv;
use nv::interfaz::{EstadoHuesped, mapeo, motivo_fallo};

use super::zonas::{GUARDA_PILA, Objeto, PAGINA, Zonas, clase, prot};
use super::EspacioLinux;
use crate::archivo::Mapeable;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::sistema::limite;
use crate::usuario;

/// Lo que se intentaba.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acceso {
    Leer,
    Escribir,
    Ejecutar,
}

/// Cómo quedó un fallo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arreglo {
    /// Se repite el acceso.
    Listo,
    /// Escribir en una página que otros ejecutan a la vez: la instrucción se
    /// corre sola (`EspacioLinux::correr_una`).
    Aparte,
    SinMapear,
    Permiso,
    /// Pasa del fin de un archivo, o su página no se pudo traer.
    Bus,
    SinMemoria,
}

/// Tiempo en que dos cambios de una página cuentan como seguidos.
const SEGUIDOS_NS: i64 = 10_000_000;
/// Cambios seguidos de una página a partir de los que se escribe aparte.
const MUCHOS_CAMBIOS: u32 = 6;
/// Lo menos que crece una pila de una vez.
const CRECE_DE_A: u64 = 16 * PAGINA;

/// Bits del código de error de un fallo de página.
const CODIGO_ESCRIBIR: u64 = 1 << 1;
const CODIGO_EJECUTAR: u64 = 1 << 4;

impl Acceso {
    pub fn de_codigo(codigo: u64) -> Acceso {
        if codigo & CODIGO_EJECUTAR != 0 {
            Acceso::Ejecutar
        } else if codigo & CODIGO_ESCRIBIR != 0 {
            Acceso::Escribir
        } else {
            Acceso::Leer
        }
    }
}

impl EspacioLinux {
    /// Resuelve un fallo en `dir`. `motivo`: `motivo_fallo::*` del núcleo.
    /// `rip`: la instrucción, si era del programa.
    pub fn resolver(&self, dir: u64, acceso: Acceso, motivo: u32, limite_pila: u64, rip: Option<u64>) -> Arreglo {
        // Se decide sin `paso`, que puede tenerlo quien corre una instrucción.
        let alterna = self.zonas.tomar().buscar(dir).is_some_and(|z| z.alterna());
        let _turno = alterna.then(|| self.paso.tomar());
        self.resolver_con_turno(dir, acceso, motivo, limite_pila, rip)
    }

    /// Como `resolver`, con el candado de `paso` ya tomado si hacía falta.
    pub(super) fn resolver_con_turno(&self, dir: u64, acceso: Acceso, motivo: u32, limite_pila: u64, rip: Option<u64>) -> Arreglo {
        let mut zonas = self.zonas.tomar();
        let pagina = dir & !(PAGINA - 1);
        // La segunda vuelta es para la zona que se partió al crecer su archivo.
        for _ in 0..2 {
            let Some(z) = zonas.buscar(dir).cloned() else {
                return self.crecer(&mut zonas, pagina, limite_pila);
            };
            let permitido = match acceso {
                Acceso::Leer => z.permisos & prot::TODO != 0,
                Acceso::Escribir => z.permisos & prot::ESCRIBIR != 0,
                Acceso::Ejecutar => z.permisos & prot::EJECUTAR != 0,
            };
            if !permitido {
                return Arreglo::Permiso;
            }
            match motivo {
                motivo_fallo::PAGINADOR => return Arreglo::Bus,
                motivo_fallo::SIN_MEMORIA => return Arreglo::SinMemoria,
                _ => {}
            }
            if z.en_objeto(pagina) >= z.objeto.fin() {
                // Lo que el archivo creció después de copiarlo se toma de él.
                let del_archivo = z.fuente.clone().filter(|f| z.propia && f.objeto.fin() > f.desplazamiento + (pagina - z.inicio));
                let Some(fuente) = del_archivo else {
                    return Arreglo::Bus;
                };
                let inicio = z.inicio;
                zonas.cambiar(pagina, z.fin, |parte| {
                    parte.objeto = fuente.objeto.clone();
                    parte.desplazamiento = fuente.desplazamiento + (parte.inicio - inicio);
                    parte.propia = false;
                });
                continue;
            }
            if acceso == Acceso::Escribir && z.privada() && !z.propia {
                return self.hacer_propia(&mut zonas, z.inicio).map_or(Arreglo::SinMemoria, |()| Arreglo::Listo);
            }
            if motivo == motivo_fallo::NO_MAPEADO {
                return self.mapear_parte(&z, pagina, z.fin).map_or(Arreglo::SinMemoria, |()| Arreglo::Listo);
            }
            let permisos = if !z.alterna() {
                // Otro hilo acaba de cambiarla, o el núcleo quedó atrás.
                super::permisos_zona(&z)
            } else {
                let seguidos = zonas.anotar_cambio(pagina, acceso);
                if acceso == Acceso::Escribir {
                    // Si la instrucción está en la misma página, nunca tendría
                    // a la vez los dos permisos.
                    let se_pisa = rip.is_some_and(|r| r & !(PAGINA - 1) == pagina || r.wrapping_add(14) & !(PAGINA - 1) == pagina);
                    if rip.is_some() && (se_pisa || seguidos > MUCHOS_CAMBIOS) {
                        return Arreglo::Aparte;
                    }
                    mapeo::LEER | mapeo::ESCRIBIR
                } else {
                    mapeo::LEER | mapeo::EJECUTAR
                }
            };
            return match self.proteger_nucleo(&z, pagina, pagina + PAGINA, permisos) {
                Ok(()) => Arreglo::Listo,
                Err(Errno::EACCES) => Arreglo::Permiso,
                Err(_) => Arreglo::SinMemoria,
            };
        }
        Arreglo::Bus
    }

    /// Hace crecer hacia abajo la zona de encima, si es de las que crecen.
    fn crecer(&self, zonas: &mut Zonas, pagina: u64, limite_pila: u64) -> Arreglo {
        let Some(z) = zonas.siguiente(pagina).filter(|z| z.es(clase::CRECE)).cloned() else {
            return Arreglo::SinMapear;
        };
        // Entre las dos no puede estar la personalidad.
        let Some((suelo, _)) = usuario::tramo(pagina).filter(|_| usuario::cabe(pagina, z.fin)) else {
            return Arreglo::SinMapear;
        };
        if z.fin - pagina > limite_pila || pagina < super::zonas::MINIMA {
            return Arreglo::SinMapear;
        }
        // Debajo queda libre la guarda, salvo que lo de abajo también crezca.
        let piso = zonas.anterior(pagina + 1).map_or(super::zonas::MINIMA, |b| {
            if b.es(clase::CRECE) { b.fin } else { b.fin.saturating_add(GUARDA_PILA) }
        });
        let piso = piso.max(suelo);
        if pagina < piso {
            return Arreglo::SinMapear;
        }
        let nuevo = pagina.min(z.inicio.saturating_sub(CRECE_DE_A)).max(piso).max(z.fin.saturating_sub(limite_pila));
        let nuevo = nuevo.next_multiple_of(PAGINA).min(pagina);
        let mut parte = z.clone();
        parte.inicio = nuevo;
        parte.fin = z.inicio;
        parte.trozos = 1;
        let largo = parte.largo();
        let mismo = z.anonima() && !z.objeto.movido() && z.desplazamiento >= largo;
        if mismo {
            parte.desplazamiento = z.desplazamiento - largo;
        } else {
            match Objeto::para_anonima(nuevo, largo) {
                Ok((o, d)) => (parte.objeto, parte.desplazamiento) = (o, d),
                Err(_) => return Arreglo::SinMemoria,
            }
            parte.propia = true;
            parte.fuente = None;
        }
        if self.mapear_nucleo(&parte).is_err() {
            return Arreglo::SinMemoria;
        }
        self.agregar(zonas, parte);
        Arreglo::Listo
    }
}

impl Zonas {
    /// Anota que `pagina` cambia de permiso y devuelve cuántas veces seguidas
    /// lo ha hecho.
    fn anotar_cambio(&mut self, pagina: u64, acceso: Acceso) -> u32 {
        let ahora = nv::tiempo::monotonico();
        let i = match self.alternadas.iter().position(|a| a.0 == pagina) {
            Some(i) => i,
            None => {
                let viejo = self.alternadas.iter().enumerate().min_by_key(|(_, a)| a.1).map_or(0, |(i, _)| i);
                self.alternadas[viejo] = (pagina, ahora, 0);
                viejo
            }
        };
        let a = &mut self.alternadas[i];
        if ahora.saturating_sub(a.1) > SEGUIDOS_NS {
            a.2 = 0;
        }
        a.1 = ahora;
        if acceso == Acceso::Escribir {
            a.2 = a.2.saturating_add(1);
        }
        a.2
    }
}

/// `RLIMIT_STACK` de un hilo.
pub fn limite_pila(h: &Hilo) -> u64 {
    h.proceso.limites.tomar().0[limite::PILA].0
}

/// El archivo pudo crecer después de mapearlo: si ahora llega hasta `dir`, la
/// zona toma de él lo que le faltaba.
fn ampliar(h: &Hilo, memoria: &EspacioLinux, dir: u64) -> bool {
    let pagina = dir & !(PAGINA - 1);
    let Some(z) = memoria.zonas.tomar().buscar(dir).cloned() else {
        return false;
    };
    let Some(fuente) = z.fuente.clone() else {
        return false;
    };
    // Se pregunta sin candados: puede ser otra pieza la que contesta.
    let escribible = !z.privada() && z.maximos & prot::ESCRIBIR != 0;
    let Ok(Mapeable::Memoria { memoria: nueva, .. }) = fuente.abierto.archivo.mapear(h, escribible) else {
        return false;
    };
    let Ok(objeto) = Objeto::de(nueva, None) else {
        return false;
    };
    let en_archivo = |d: u64| fuente.desplazamiento + (d - z.inicio);
    if objeto.fin() <= en_archivo(pagina) {
        return false;
    }
    let mut zonas = memoria.zonas.tomar();
    // Mientras tanto pudo cambiar lo que hay ahí: entonces se repite el acceso.
    let igual = zonas.buscar(dir).is_some_and(|x| {
        x.inicio == z.inicio && x.fin == z.fin && x.fuente.as_ref().is_some_and(|f| Arc::ptr_eq(&f.abierto, &fuente.abierto))
    });
    if !igual {
        return true;
    }
    // Lo que ya tenía sigue en su objeto.
    let desde = z.inicio + z.objeto.fin().saturating_sub(z.desplazamiento).min(pagina - z.inicio);
    zonas.cambiar(desde, z.fin, |parte| {
        parte.objeto = objeto.clone();
        parte.desplazamiento = en_archivo(parte.inicio);
        parte.propia = false;
        if let Some(f) = &mut parte.fuente {
            f.objeto = objeto.clone();
        }
    });
    true
}

/// Atiende el fallo de página con que salió el programa. `Err`: hay que
/// volverlo señal, y el motivo que quedó en su estado dice cuál.
pub fn atender(h: &Hilo) -> Res<()> {
    let memoria = h.memoria();
    let limite = limite_pila(h);
    // SEGURIDAD: lo llama el propio hilo desde su bucle, sin otra referencia viva.
    let e: &mut EstadoHuesped = unsafe { &mut h.propio().huesped };
    let acceso = Acceso::de_codigo(e.codigo_error);
    if usuario::tramo(e.direccion_fallo).is_none() {
        e.motivo_fallo = motivo_fallo::NO_MAPEADO;
        return Err(Errno::EFAULT);
    }
    let mut arreglo = memoria.resolver(e.direccion_fallo, acceso, e.motivo_fallo, limite, Some(e.registros.rip));
    if arreglo == Arreglo::Bus && e.motivo_fallo != motivo_fallo::PAGINADOR && ampliar(h, &memoria, e.direccion_fallo) {
        arreglo = memoria.resolver(e.direccion_fallo, acceso, motivo_fallo::NO_MAPEADO, limite, Some(e.registros.rip));
    }
    if arreglo == Arreglo::Aparte {
        arreglo = match memoria.correr_una(e, limite) {
            Ok(()) => return Ok(()),
            // La excepción que dio la instrucción ya está en el estado.
            Err(None) => return Err(Errno::EFAULT),
            Err(Some(a)) => a,
        };
    }
    e.motivo_fallo = match arreglo {
        Arreglo::Listo | Arreglo::Aparte => return Ok(()),
        Arreglo::SinMapear => motivo_fallo::NO_MAPEADO,
        Arreglo::Permiso => motivo_fallo::PERMISO,
        Arreglo::Bus => motivo_fallo::PAGINADOR,
        Arreglo::SinMemoria => motivo_fallo::SIN_MEMORIA,
    };
    Err(Errno::EFAULT)
}

/// La personalidad no pudo tocar `dir` del programa: lo resuelve si el
/// programa sí podría. Para `copia`.
pub fn propio(h: &Hilo, dir: u64, escribir: bool) -> bool {
    let (memoria, limite) = (h.memoria(), limite_pila(h));
    let acceso = if escribir { Acceso::Escribir } else { Acceso::Leer };
    // El núcleo no dice por qué falló una copia: se prueba como permiso, que
    // arregla los pedidos de escribir, y lo no mapeado se consulta.
    let motivo = if memoria.espacio.consultar(dir).is_ok() { motivo_fallo::PERMISO } else { motivo_fallo::NO_MAPEADO };
    match memoria.resolver(dir, acceso, motivo, limite, None) {
        Arreglo::Listo => true,
        Arreglo::Bus => {
            ampliar(h, &memoria, dir) && memoria.resolver(dir, acceso, motivo_fallo::NO_MAPEADO, limite, None) == Arreglo::Listo
        }
        _ => false,
    }
}
