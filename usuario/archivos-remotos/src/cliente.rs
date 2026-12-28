//! El sistema de archivos visto por quien lo monta.

use alloc::vec::Vec;

use biblioteca as nv;
use comun::archivos::{
    Atributos, Cambios, Capacidades, Desenlace, EntradaDirectorio, ErrorArchivos, InfoVolumen, LecturaDirectorio,
    MAX_NOMBRE, Nodo, NodoNuevo, SistemaArchivos, Tiempo,
};
use nv::Canal;
use nv::tiempo::{Duracion, Instante};

use crate::traza::{Escritor, Lector, a_error, a_tipo, de_tipo, roto};
use crate::{TROZO, operacion};

/// Lo que se espera cada respuesta.
const PLAZO: Duracion = Duracion::desde_s(10);

pub struct Cliente {
    canal: Canal,
    raiz: Nodo,
    capacidades: Capacidades,
    solo_lectura: bool,
    /// Dejó de contestar: todo lo demás falla sin esperar.
    perdido: bool,
}

fn sin_respuesta() -> ErrorArchivos {
    ErrorArchivos::Corrupto { texto: "quien comparte la carpeta no contesta", numero: 0 }
}

/// Los datos de una respuesta buena.
struct Respuesta(Vec<u8>);

impl Respuesta {
    fn lector(&self) -> Lector<'_> {
        Lector(self.0.get(4..).unwrap_or_default())
    }
}

impl Cliente {
    /// Pregunta al otro lado cómo es lo que comparte.
    pub fn nuevo(canal: Canal) -> Result<Cliente, ErrorArchivos> {
        let mut c = Cliente { canal, raiz: 0, capacidades: Capacidades(0), solo_lectura: true, perdido: false };
        let r = c.llamar(operacion::PRESENTAR, Escritor::default())?;
        let mut l = r.lector();
        c.raiz = l.u64()?;
        c.capacidades = Capacidades(l.u32()?);
        c.solo_lectura = l.u8()? != 0;
        Ok(c)
    }

    fn llamar(&mut self, operacion: u32, parametros: Escritor) -> Result<Respuesta, ErrorArchivos> {
        if self.perdido {
            return Err(sin_respuesta());
        }
        let mut bytes = Vec::with_capacity(4 + parametros.0.len());
        bytes.extend_from_slice(&operacion.to_le_bytes());
        bytes.extend_from_slice(&parametros.0);
        let Ok(m) = self.canal.llamar(&bytes, Instante::ahora().mas(PLAZO).plazo()) else {
            self.perdido = true;
            return Err(sin_respuesta());
        };
        let mut l = Lector(&m.datos);
        match l.u32()? {
            0 => Ok(Respuesta(m.datos)),
            codigo => Err(a_error(codigo, l.u64()?)),
        }
    }

    fn con_nombre(&mut self, operacion: u32, directorio: Nodo, nombre: &[u8]) -> Result<Respuesta, ErrorArchivos> {
        if nombre.len() > MAX_NOMBRE {
            return Err(ErrorArchivos::NombreLargo);
        }
        let mut p = Escritor::default();
        p.u64(directorio).bytes(nombre);
        self.llamar(operacion, p)
    }
}

impl SistemaArchivos for Cliente {
    fn raiz(&self) -> Nodo {
        self.raiz
    }

    fn capacidades(&self) -> Capacidades {
        self.capacidades
    }

    fn info_volumen(&mut self) -> Result<InfoVolumen, ErrorArchivos> {
        let r = self.llamar(operacion::VOLUMEN, Escritor::default())?;
        let mut l = r.lector();
        Ok(InfoVolumen {
            formato: "compartida",
            tamano_bloque: l.u32()?.max(512),
            bloques_totales: l.u64()?,
            bloques_libres: l.u64()?,
            bloques_disponibles: l.u64()?,
            nodos_totales: l.u64()?,
            nodos_libres: l.u64()?,
            nombre_maximo: l.u32()?.min(MAX_NOMBRE as u32),
            tamano_maximo_archivo: l.u64()?,
            solo_lectura: self.solo_lectura,
            identificador: None,
            etiqueta: None,
        })
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    /// Las horas las pone el anfitrión.
    fn poner_hora(&mut self, _ahora: Tiempo) {}

    fn vaciar(&mut self) -> Result<(), ErrorArchivos> {
        self.llamar(operacion::VACIAR, Escritor::default()).map(drop)
    }

    fn asegurar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        let mut p = Escritor::default();
        p.u64(nodo);
        self.llamar(operacion::ASEGURAR, p).map(drop)
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Nodo, ErrorArchivos> {
        self.con_nombre(operacion::BUSCAR, directorio, nombre)?.lector().u64()
    }

    fn atributos(&mut self, nodo: Nodo) -> Result<Atributos, ErrorArchivos> {
        let mut p = Escritor::default();
        p.u64(nodo);
        self.llamar(operacion::ATRIBUTOS, p)?.lector().atributos()
    }

    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let mut p = Escritor::default();
        p.u64(nodo);
        let r = self.llamar(operacion::LEER_SIMBOLICO, p)?;
        let texto = r.lector().bytes()?;
        for (d, o) in destino.iter_mut().zip(texto) {
            *d = *o;
        }
        Ok(texto.len())
    }

    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> Result<LecturaDirectorio, ErrorArchivos> {
        let pedir = |c: &mut Cliente, tope: u32| {
            let mut p = Escritor::default();
            p.u64(directorio).u64(posicion).u32(tope);
            c.llamar(operacion::LEER_DIRECTORIO, p)
        };
        let r = pedir(self, u32::MAX)?;
        let mut l = r.lector();
        let (siguiente, termino, cuantas) = (l.u64()?, l.u8()? != 0, l.u32()?);
        let mut entregadas = 0;
        while entregadas < cuantas {
            let nodo = l.u64()?;
            let tipo = a_tipo(l.u8()?)?;
            let nombre = l.bytes()?;
            if !entrega(EntradaDirectorio { nodo, tipo, nombre }) {
                // La posición de la que no cupo: se pide hasta justo antes.
                let siguiente = if entregadas == 0 { posicion } else { pedir(self, entregadas)?.lector().u64()? };
                return Ok(LecturaDirectorio { siguiente, termino: false, entregadas });
            }
            entregadas += 1;
        }
        Ok(LecturaDirectorio { siguiente, termino, entregadas })
    }

    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let mut hecho = 0;
        for trozo in destino.chunks_mut(TROZO) {
            let mut p = Escritor::default();
            p.u64(nodo).u64(posicion.saturating_add(hecho as u64)).u32(trozo.len() as u32);
            let r = match self.llamar(operacion::LEER, p) {
                Ok(r) => r,
                Err(e) if hecho == 0 => return Err(e),
                Err(_) => break,
            };
            let datos = r.lector().bytes()?;
            let n = datos.len().min(trozo.len());
            for (d, o) in trozo.iter_mut().zip(datos) {
                *d = *o;
            }
            hecho += n;
            if n < trozo.len() {
                break;
            }
        }
        Ok(hecho)
    }

    fn escribir(&mut self, nodo: Nodo, posicion: u64, origen: &[u8]) -> Result<usize, ErrorArchivos> {
        let mut hecho = 0;
        for trozo in origen.chunks(TROZO) {
            let mut p = Escritor::default();
            p.u64(nodo).u64(posicion.saturating_add(hecho as u64)).bytes(trozo);
            let escritos = self.llamar(operacion::ESCRIBIR, p).and_then(|r| r.lector().u32());
            let n = match escritos {
                Ok(n) => (n as usize).min(trozo.len()),
                Err(e) if hecho == 0 => return Err(e),
                Err(_) => break,
            };
            hecho += n;
            if n < trozo.len() {
                break;
            }
        }
        Ok(hecho)
    }

    fn truncar(&mut self, nodo: Nodo, tamano: u64) -> Result<(), ErrorArchivos> {
        let mut p = Escritor::default();
        p.u64(nodo).u64(tamano);
        self.llamar(operacion::TRUNCAR, p).map(drop)
    }

    fn cambiar_atributos(&mut self, nodo: Nodo, cambios: &Cambios) -> Result<Atributos, ErrorArchivos> {
        let mut p = Escritor::default();
        p.u64(nodo).cambios(cambios);
        self.llamar(operacion::CAMBIAR, p)?.lector().atributos()
    }

    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> Result<Nodo, ErrorArchivos> {
        if nuevo.aparato.is_some() {
            return Err(ErrorArchivos::NoSoportado);
        }
        let mut p = Escritor::default();
        p.u64(directorio).u8(de_tipo(nuevo.tipo)).u16(nuevo.permisos.0).u32(nuevo.dueno).u32(nuevo.grupo).bytes(nombre);
        self.llamar(operacion::CREAR, p)?.lector().u64()
    }

    fn crear_simbolico(
        &mut self,
        directorio: Nodo,
        nombre: &[u8],
        destino: &[u8],
        dueno: u32,
        grupo: u32,
    ) -> Result<Nodo, ErrorArchivos> {
        let mut p = Escritor::default();
        p.u64(directorio).u32(dueno).u32(grupo).bytes(nombre).bytes(destino);
        self.llamar(operacion::CREAR_SIMBOLICO, p)?.lector().u64()
    }

    fn enlazar(&mut self, directorio: Nodo, nombre: &[u8], nodo: Nodo) -> Result<(), ErrorArchivos> {
        let mut p = Escritor::default();
        p.u64(directorio).u64(nodo).bytes(nombre);
        self.llamar(operacion::ENLAZAR, p).map(drop)
    }

    fn desenlazar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.con_nombre(operacion::DESENLAZAR, directorio, nombre)?.lector().desenlace()
    }

    fn quitar_directorio(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.con_nombre(operacion::QUITAR_DIRECTORIO, directorio, nombre)?.lector().desenlace()
    }

    fn renombrar(
        &mut self,
        directorio_origen: Nodo,
        nombre_origen: &[u8],
        directorio_destino: Nodo,
        nombre_destino: &[u8],
    ) -> Result<Option<Desenlace>, ErrorArchivos> {
        let mut p = Escritor::default();
        p.u64(directorio_origen).u64(directorio_destino).bytes(nombre_origen).bytes(nombre_destino);
        let r = self.llamar(operacion::RENOMBRAR, p)?;
        let mut l = r.lector();
        if l.u8()? == 0 { Ok(None) } else { l.desenlace().map(Some).map_err(|_| roto()) }
    }

    fn liberar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        let mut p = Escritor::default();
        p.u64(nodo);
        self.llamar(operacion::LIBERAR, p).map(drop)
    }
}
