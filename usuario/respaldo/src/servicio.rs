//! El bucle del servicio: los pedidos del núcleo a cada almacén, las peticiones
//! de los clientes, la energía y lo que la política hace cada cierto tiempo.
//! Un solo hilo; ninguna llamada al núcleo espera con un pedido sin contestar.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::mem::size_of;

use biblioteca as nv;
use comun::bloques::{AparatoBloques, DiscoMemoria};
use comun::llamadas::{PLAZO_INFINITO, PedidoRespaldo, ResultadoRespaldo, TipoObjeto, modo_espera, paquete, respaldo, senales};
use nv::canal::{ManijaRecibida, Peticion as PeticionCanal};
use nv::energia::{Oyente, REANUDADO, SUSPENDIENDO};
use nv::tiempo::{Duracion, Instante, plazo_en};
use nv::{Canal, Error, Grupo, Proceso, Puerto, Recurso, Respaldo, eprintln};

use crate::aparato::{
    self, Cabecera, FalloPagina, PAGINA, Pagina, RACHA, RangoDisco, RangoUsb, Ubicacion, Volumen,
};
use crate::comprimida::{Comprimida, Entrada, palabra_unica};
use crate::politica::{Politica, accion};
use crate::{InfoAlmacen, MAX_TEXTO, Peticion, Respuesta, bytes_de, leer, opciones, operacion, tipo_almacen};

/// Lo que el servicio recibe del mensaje inicial.
pub struct Recursos {
    pub respaldo: Recurso,
    /// Sin él no se sabe la memoria total ni cuándo es crítica.
    pub mediciones: Option<Recurso>,
}

const CLAVE_ENERGIA: u64 = 1;
/// Lugar en el canal de un suscriptor con avisos pendientes: solo despierta.
const CLAVE_SALIDA: u64 = 2;
/// Claves de las conexiones: desde esta.
const CLAVE_CONEXION: u64 = 1 << 32;
/// Clave del fin de la retirada de un almacén: esta más su id.
const CLAVE_RETIRADO: u64 = 1 << 33;
/// Pedidos del núcleo que se toman de una vez.
const LOTE: usize = 64;
/// Cada cuánto se miran los límites, la memoria crítica y lo frío.
const RITMO: Duracion = Duracion::desde_ms(250);
/// Decisiones que se recuerdan.
const DECISIONES: usize = 200;
/// Las frías que se descargan en cada tanda.
const TANDA: usize = RACHA;

/// Las cuentas de un almacén.
#[derive(Default)]
struct Cuentas {
    guardadas: u64,
    cargadas: u64,
    soltadas: u64,
    fallos_guardar: u64,
    fallos_cargar: u64,
}

enum Datos {
    Comprimida(Box<Comprimida>),
    Aparato {
        volumen: Box<Volumen>,
        /// Lugares del núcleo: dónde está cada ranura.
        ranuras: Vec<Option<Ubicacion>>,
        /// Páginas reservadas para la memoria comprimida y cuántas usa.
        reserva: u64,
        descargadas: u64,
    },
}

/// Un cliente que espera que un almacén termine de salir.
struct Espera {
    conexion: u64,
    peticion: u32,
}

struct Almacen {
    id: u32,
    prioridad: u32,
    respaldo: Respaldo,
    /// Lugares ofrecidos al núcleo.
    ofrecidas: u64,
    cuentas: Cuentas,
    datos: Datos,
    /// Fallo provocado: las páginas que empiecen con esta palabra se dañan.
    marca: Option<u64>,
    /// Es de memoria (se le pueden provocar fallos).
    de_memoria: bool,
    retirando: Option<Espera>,
    perdidas: u64,
}

fn empieza_con(p: &Pagina, marca: Option<u64>) -> bool {
    marca.is_some_and(|m| p[..8] == m.to_le_bytes())
}

struct Conexion {
    clave: u64,
    canal: Canal,
}

enum Objetivo {
    Proceso(Proceso),
    Grupo(Grupo),
}

impl Objetivo {
    fn bytes(&self) -> Option<u64> {
        match self {
            Objetivo::Proceso(p) => p.info_proceso().ok().filter(|i| i.terminado == 0).map(|i| i.memoria_residente),
            Objetivo::Grupo(g) => g.info_grupo().ok().filter(|i| i.procesos > 0).map(|i| i.memoria),
        }
    }
}

struct Vigilado {
    numero: u32,
    nombre: String,
    excluido: bool,
    objetivo: Objetivo,
}

struct LimiteGrupo {
    id: u64,
    grupo: Grupo,
    bytes: u64,
}

/// Lo que responde una operación: valor, cantidad y cuerpo. `None` = más tarde.
type Contestacion = Option<(u64, u32, Vec<u8>)>;
type Fallo = (Error, String);

fn fallo(e: Error, texto: impl Into<String>) -> Fallo {
    (e, texto.into())
}

struct Servicio {
    puerto: Puerto,
    recursos: Recursos,
    politica: Politica,
    almacenes: Vec<Almacen>,
    conexiones: Vec<Conexion>,
    suscriptores: Vec<nv::canal::Buzon>,
    vigilados: Vec<Vigilado>,
    limites: Vec<LimiteGrupo>,
    /// Procesos excluidos (identificadores).
    excluidos: Vec<u64>,
    decisiones: VecDeque<String>,
    energia: Option<Oyente>,
    clave: [u8; 64],
    semilla: u64,
    siguiente_id: u32,
    siguiente_conexion: u64,
    siguiente_vigilado: u32,
    critica_desde: Option<Instante>,
    arranque: Instante,
    proximo: Instante,
    entrada: Vec<u8>,
    salida: Vec<u8>,
}

impl Servicio {
    fn anotar(&mut self, texto: String) {
        eprintln!("respaldo: {}", texto);
        if self.decisiones.len() == DECISIONES {
            self.decisiones.pop_front();
        }
        let t = self.arranque.transcurrido();
        self.decisiones.push_back(format!("[{}] {}", t, texto));
    }

    fn avisar(&mut self, texto: String) {
        self.suscriptores.retain_mut(|c| c.enviar(texto.as_bytes()) != Err(Error::ParCerrado));
        self.anotar(texto);
    }

    fn ahora_s(&self) -> u32 {
        (self.arranque.transcurrido().como_ns() / 1_000_000_000) as u32
    }

    fn indice(&self, id: u32) -> Option<usize> {
        self.almacenes.iter().position(|a| a.id == id)
    }

    fn memoria_total(&self) -> Option<u64> {
        self.recursos.mediciones.as_ref()?.mediciones_sistema().ok().map(|m| m.memoria_total)
    }

    fn limite_de(&self, c: &Comprimida) -> u64 {
        if c.limite_propio != 0 {
            return c.limite_propio;
        }
        let total = self.memoria_total().unwrap_or(0);
        total / 1000 * u64::from(self.politica.limite_comprimida_milesimas)
    }

    /// El aparato con más prioridad que todavía admite descargas.
    fn destino_descarga(&self) -> Option<usize> {
        self.almacenes
            .iter()
            .enumerate()
            .filter(|(_, a)| a.retirando.is_none())
            .filter(|(_, a)| matches!(&a.datos, Datos::Aparato { reserva, descargadas, .. } if descargadas < reserva))
            .max_by_key(|(_, a)| a.prioridad)
            .map(|(i, _)| i)
    }

    /// Escribe `paginas` en la reserva del aparato `d` para las ranuras de la
    /// comprimida `c`. Devuelve cuáles quedaron.
    fn descargar_paginas(&mut self, c: usize, d: usize, ranuras: &[u64], paginas: &[&Pagina]) -> Vec<bool> {
        let marca = self.almacenes[d].marca;
        let id = self.almacenes[d].id;
        let Datos::Aparato { volumen, reserva, descargadas, .. } = &mut self.almacenes[d].datos else {
            return vec![false; ranuras.len()];
        };
        let caben = (*reserva - *descargadas).min(ranuras.len() as u64) as usize;
        let resultados = volumen.guardar(&paginas[..caben], &|p| empieza_con(p, marca));
        let mut hechas = vec![false; ranuras.len()];
        let mut nuevas = Vec::new();
        let mut errores = None;
        for (k, r) in resultados.into_iter().enumerate() {
            match r {
                Ok(u) => {
                    *descargadas += 1;
                    nuevas.push((k, u));
                }
                Err(e) => errores = Some(e),
            }
        }
        if let Some(e) = errores {
            self.anotar(format!("almacén {}: no se pudo escribir lo que se descargaba: {:?}", id, e));
        }
        for (k, u) in nuevas {
            self.liberar_ranura(c, ranuras[k]);
            if let Datos::Comprimida(com) = &mut self.almacenes[c].datos {
                hechas[k] = com.poner_descargada(ranuras[k], id, u);
            }
        }
        hechas
    }

    /// Libera lo que la comprimida `c` tenga en `ranura`, esté donde esté.
    fn liberar_ranura(&mut self, c: usize, ranura: u64) {
        let Datos::Comprimida(com) = &mut self.almacenes[c].datos else { return };
        if let Some((id, u)) = com.soltar(ranura) {
            if let Some(d) = self.indice(id) {
                if let Datos::Aparato { volumen, descargadas, .. } = &mut self.almacenes[d].datos {
                    volumen.soltar(u);
                    *descargadas -= 1;
                }
            }
        }
    }

    /// Pasa al aparato hasta `maximo` páginas frías de la comprimida `c`.
    fn descargar_frias(&mut self, c: usize, maximo: usize, antes_de_s: Option<u32>) -> u64 {
        let Some(d) = self.destino_descarga() else { return 0 };
        let Datos::Comprimida(com) = &mut self.almacenes[c].datos else { return 0 };
        let frias = com.frias(maximo.min(TANDA), antes_de_s);
        if frias.is_empty() {
            return 0;
        }
        let mut datos = vec![0u8; frias.len() * PAGINA];
        let mut buenas = Vec::new();
        for (k, &(ranura, _)) in frias.iter().enumerate() {
            match com.leer(u64::from(ranura), &mut datos[k * PAGINA..(k + 1) * PAGINA]) {
                Ok(()) => buenas.push(k),
                // Se queda donde está: quien la pida recibirá el error.
                Err((e, o)) => eprintln!("respaldo: la ranura {} no descomprime igual (suma {:#x}, era {:#x})", ranura, o, e),
            }
        }
        let ranuras: Vec<u64> = buenas.iter().map(|&k| u64::from(frias[k].0)).collect();
        let paginas: Vec<&Pagina> = buenas
            .iter()
            .filter_map(|&k| <&Pagina>::try_from(&datos[k * PAGINA..(k + 1) * PAGINA]).ok())
            .collect();
        let hechas = self.descargar_paginas(c, d, &ranuras, &paginas);
        let quedan: Vec<(u32, u32)> =
            buenas.iter().zip(&hechas).filter(|&(_, &h)| !h).map(|(&k, _)| frias[k]).collect();
        if let Datos::Comprimida(com) = &mut self.almacenes[c].datos {
            com.devolver_frias(&quedan);
        }
        hechas.iter().filter(|&&h| h).count() as u64
    }

    /// Guarda una página en la comprimida `c`. `false` = hay que escribirla
    /// en un aparato (no comprime o no cabe).
    fn guardar_en_memoria(&mut self, c: usize, ranura: u64, pagina: &Pagina) -> bool {
        self.liberar_ranura(c, ranura);
        let marca = self.almacenes[c].marca;
        let alterar = empieza_con(pagina, marca);
        let ahora = self.ahora_s();
        let max = self.politica.max_comprimido as usize;
        let Datos::Comprimida(com) = &mut self.almacenes[c].datos else { return false };
        if let Some(p) = palabra_unica(pagina) {
            return com.poner_igual(ranura, if alterar { p ^ 1 << 63 } else { p });
        }
        let mut trabajo = [0u8; PAGINA];
        let Some(n) = com.comprimir(pagina, max, &mut trabajo) else { return false };
        let Datos::Comprimida(com) = &self.almacenes[c].datos else { return false };
        let limite = self.limite_de(com);
        if !com.reserva.cabe(n, limite) {
            self.descargar_frias(c, TANDA, None);
        }
        let Datos::Comprimida(com) = &mut self.almacenes[c].datos else { return false };
        com.reserva.cabe(n, limite) && com.poner(ranura, pagina, &trabajo[..n], ahora, alterar)
    }

    /// Guarda las páginas de pedidos `GUARDAR` seguidos (las de `self.entrada`
    /// desde `desde`) y da el resultado de cada uno.
    fn guardar(&mut self, i: usize, pedidos: &[PedidoRespaldo], desde: usize, estados: &mut [i64]) {
        let entrada = core::mem::take(&mut self.entrada);
        let paginas: Vec<&Pagina> = (0..pedidos.len())
            .filter_map(|k| <&Pagina>::try_from(&entrada[(desde + k) * PAGINA..(desde + k + 1) * PAGINA]).ok())
            .collect();
        if matches!(self.almacenes[i].datos, Datos::Comprimida(_)) {
            let mut resto = Vec::new();
            for (k, p) in pedidos.iter().enumerate() {
                if !self.guardar_en_memoria(i, p.ranura, paginas[k]) {
                    resto.push(k);
                }
            }
            if !resto.is_empty() {
                let ranuras: Vec<u64> = resto.iter().map(|&k| pedidos[k].ranura).collect();
                let suyas: Vec<&Pagina> = resto.iter().map(|&k| paginas[k]).collect();
                let hechas = match self.destino_descarga() {
                    Some(d) => self.descargar_paginas(i, d, &ranuras, &suyas),
                    None => vec![false; resto.len()],
                };
                for (&k, hecha) in resto.iter().zip(hechas) {
                    if !hecha {
                        // La página se queda en memoria, intacta.
                        estados[k] = -(Error::SinMemoria as i64);
                    }
                }
            }
        } else {
            let marca = self.almacenes[i].marca;
            let id = self.almacenes[i].id;
            let mut error = None;
            if let Datos::Aparato { volumen, ranuras, .. } = &mut self.almacenes[i].datos {
                for p in pedidos {
                    if let Some(u) = ranuras.get_mut(p.ranura as usize).and_then(Option::take) {
                        volumen.soltar(u);
                    }
                }
                let resultados = volumen.guardar(&paginas, &|p| empieza_con(p, marca));
                for (k, r) in resultados.into_iter().enumerate() {
                    let ranura = pedidos[k].ranura as usize;
                    match r {
                        Ok(u) if ranura < ranuras.len() => ranuras[ranura] = Some(u),
                        Ok(u) => {
                            volumen.soltar(u);
                            estados[k] = -(Error::FueraDeRango as i64);
                        }
                        Err(e) => {
                            estados[k] = -(Error::Hardware as i64);
                            error = Some((ranura, e));
                        }
                    }
                }
            }
            if let Some((ranura, e)) = error {
                self.anotar(format!("almacén {}: no se pudo escribir la ranura {}: {:?}", id, ranura, e));
            }
        }
        self.entrada = entrada;
        for &e in estados.iter() {
            let c = &mut self.almacenes[i].cuentas;
            if e == 0 {
                c.guardadas += 1;
            } else {
                c.fallos_guardar += 1;
            }
        }
    }

    fn decir_fallo(&mut self, id: u32, ranura: u64, f: FalloPagina) {
        let causa = match f {
            FalloPagina::Leer(e) => format!("el aparato no la devolvió: {:?}", e),
            FalloPagina::Distinta { esperada, obtenida } => {
                format!("volvió distinta (suma {:#018x}, se guardó {:#018x}); no se entrega", obtenida, esperada)
            }
        };
        self.anotar(format!("almacén {}: ranura {}: {}", id, ranura, causa));
    }

    /// Carga las páginas de pedidos `CARGAR` seguidos en `self.salida` desde `desde`.
    fn cargar(&mut self, i: usize, pedidos: &[PedidoRespaldo], desde: usize, estados: &mut [i64]) {
        let mut salida = core::mem::take(&mut self.salida);
        let id = self.almacenes[i].id;
        // Las que están en aparatos se leen juntas al final: (almacén, k, ubicación).
        let mut lejanas: Vec<(usize, usize, Ubicacion)> = Vec::new();
        for (k, p) in pedidos.iter().enumerate() {
            let destino = &mut salida[(desde + k) * PAGINA..(desde + k + 1) * PAGINA];
            let mut error = None;
            match &self.almacenes[i].datos {
                Datos::Aparato { ranuras, .. } => match ranuras.get(p.ranura as usize).copied().flatten() {
                    Some(u) => lejanas.push((i, k, u)),
                    None => error = Some((0, 0)),
                },
                Datos::Comprimida(com) => match com.entrada(p.ranura) {
                    Entrada::Descargada { almacen, ubicacion } => match self.indice(almacen) {
                        Some(d) => lejanas.push((d, k, ubicacion)),
                        None => error = Some((0, 0)),
                    },
                    _ => error = com.leer(p.ranura, destino).err(),
                },
            }
            if let Some((esperada, obtenida)) = error {
                destino.fill(0);
                estados[k] = -(Error::Hardware as i64);
                self.anotar(format!(
                    "almacén {}: ranura {}: no se puede entregar (suma {:#018x}, se guardó {:#018x})",
                    id, p.ranura, obtenida, esperada
                ));
            }
        }
        lejanas.sort_by_key(|&(d, _, u)| (d, u.pagina));
        let mut n = 0;
        while n < lejanas.len() {
            let d = lejanas[n].0;
            let grupo: Vec<(usize, usize, Ubicacion)> = lejanas[n..].iter().take_while(|x| x.0 == d).copied().collect();
            n += grupo.len();
            let ubicaciones: Vec<Ubicacion> = grupo.iter().map(|x| x.2).collect();
            let mut leidas = vec![0u8; grupo.len() * PAGINA];
            let Datos::Aparato { volumen, .. } = &mut self.almacenes[d].datos else { continue };
            let resultados = volumen.cargar(&ubicaciones, &mut leidas);
            for (j, r) in resultados.into_iter().enumerate() {
                let k = grupo[j].1;
                salida[(desde + k) * PAGINA..(desde + k + 1) * PAGINA].copy_from_slice(&leidas[j * PAGINA..(j + 1) * PAGINA]);
                if let Err(f) = r {
                    estados[k] = -(Error::Hardware as i64);
                    self.decir_fallo(self.almacenes[d].id, pedidos[k].ranura, f);
                }
            }
        }
        self.salida = salida;
        for &e in estados.iter() {
            let c = &mut self.almacenes[i].cuentas;
            if e == 0 {
                c.cargadas += 1;
            } else {
                c.fallos_cargar += 1;
            }
        }
    }

    fn soltar(&mut self, i: usize, ranura: u64) {
        self.almacenes[i].cuentas.soltadas += 1;
        match &mut self.almacenes[i].datos {
            Datos::Comprimida(_) => self.liberar_ranura(i, ranura),
            Datos::Aparato { volumen, ranuras, .. } => {
                if let Some(u) = ranuras.get_mut(ranura as usize).and_then(Option::take) {
                    volumen.soltar(u);
                }
            }
        }
    }

    /// Atiende todo lo que el núcleo tenga pedido al almacén `id`.
    fn atender_almacen(&mut self, id: u32) {
        loop {
            let Some(i) = self.indice(id) else { return };
            let mut pedidos = [PedidoRespaldo::default(); LOTE];
            let n = match self.almacenes[i].respaldo.tomar(&mut pedidos, &mut self.entrada) {
                Ok(n) => n.min(LOTE),
                Err(e) => {
                    self.anotar(format!("almacén {}: RespaldoTomar: {} ({:?})", id, e.nombre(), e));
                    return;
                }
            };
            if n == 0 {
                return;
            }
            let mut resultados: Vec<ResultadoRespaldo> = Vec::with_capacity(n);
            let mut k = 0;
            while k < n {
                let tipo = pedidos[k].tipo;
                // Los seguidos del mismo tipo van juntos.
                let mut fin = k + 1;
                while fin < n && pedidos[fin].tipo == tipo && !pedidos[k..fin].iter().any(|p| p.ranura == pedidos[fin].ranura) {
                    fin += 1;
                }
                let grupo = &pedidos[k..fin];
                let mut estados = vec![0i64; grupo.len()];
                match tipo {
                    respaldo::GUARDAR => self.guardar(i, grupo, k, &mut estados),
                    respaldo::CARGAR => {
                        // El resultado `r` devuelve su página en `salida[r]`.
                        self.cargar(i, grupo, resultados.len(), &mut estados);
                    }
                    respaldo::SOLTAR => {
                        for p in grupo {
                            self.soltar(i, p.ranura);
                        }
                        k = fin;
                        continue;
                    }
                    otro => {
                        self.anotar(format!("almacén {}: pedido de tipo {} desconocido", id, otro));
                        estados.fill(-(Error::NoSoportado as i64));
                    }
                }
                resultados.extend(grupo.iter().zip(estados).map(|(p, estado)| ResultadoRespaldo { id: p.id, estado }));
                k = fin;
            }
            if !resultados.is_empty() {
                let largo = resultados.len() * PAGINA;
                if let Err(e) = self.almacenes[i].respaldo.completar(&resultados, &self.salida[..largo]) {
                    self.anotar(format!("almacén {}: RespaldoCompletar de {} pedidos: {} ({:?})", id, resultados.len(), e.nombre(), e));
                }
            }
        }
    }

    fn crear_almacen(&mut self, ofrecidas: u64, prioridad: u32, datos: Datos, de_memoria: bool) -> Result<u32, Fallo> {
        self.recursos
            .respaldo
            .respaldo_politica(&self.politica.del_nucleo())
            .map_err(|e| fallo(e, "RespaldoPolitica"))?;
        let id = self.siguiente_id;
        let respaldo = Respaldo::crear(&self.recursos.respaldo, &self.puerto, u64::from(id), ofrecidas, prioridad)
            .map_err(|e| fallo(e, format!("RespaldoCrear de {} ranuras", ofrecidas)))?;
        self.siguiente_id += 1;
        self.almacenes.push(Almacen {
            id,
            prioridad,
            respaldo,
            ofrecidas,
            cuentas: Cuentas::default(),
            datos,
            marca: None,
            de_memoria,
            retirando: None,
            perdidas: 0,
        });
        self.anotar(format!("almacén {} agregado: {} ranuras, prioridad {}", id, ofrecidas, prioridad));
        Ok(id)
    }

    fn agregar_comprimida(&mut self, limite: u64, prioridad: u32) -> Result<u32, Fallo> {
        let efectivo = if limite != 0 {
            limite
        } else {
            let total = self.memoria_total().ok_or_else(|| {
                fallo(Error::SinDerechos, "sin el recurso de mediciones no se sabe la memoria total: hay que dar el límite en bytes")
            })?;
            total / 1000 * u64::from(self.politica.limite_comprimida_milesimas)
        };
        if efectivo < crate::reserva::TRAMO as u64 {
            return Err(fallo(Error::ArgumentoInvalido, "el límite de la memoria comprimida es menor que un tramo de 64 KiB"));
        }
        // Se ofrecen tres páginas por cada una del límite: lo que se espera que comprima.
        let ofrecidas = (efectivo / PAGINA as u64).saturating_mul(3).min((1 << 30) - 1);
        let c = Comprimida::nueva(ofrecidas, self.semilla, limite);
        self.crear_almacen(ofrecidas, prioridad, Datos::Comprimida(Box::new(c)), true)
    }

    fn agregar_aparato(
        &mut self,
        mut ap: Box<dyn AparatoBloques>,
        preparar: bool,
        forzar: bool,
        prioridad: u32,
        de_memoria: bool,
    ) -> Result<u32, Fallo> {
        let mut identificador = [0u8; 16];
        nv::llamada::azar_obtener(&mut identificador).map_err(|e| fallo(e, "AzarObtener"))?;
        let cabecera: Cabecera = aparato::abrir_o_preparar(ap.as_mut(), preparar, forzar, identificador).map_err(|f| match f {
            aparato::Fallo::Ajeno(que) => {
                fallo(Error::YaExiste, format!("ahí hay {}: no se prepara sin la orden explícita de pisarlo", que))
            }
            aparato::Fallo::SinCabecera => fallo(Error::FormatoInvalido, "no hay un almacén preparado (falta PREPARAR)"),
            aparato::Fallo::Tamano => fallo(Error::NoSoportado, "el aparato es muy chico o su bloque no divide a 4096"),
            aparato::Fallo::Bloques(e) => fallo(Error::Hardware, format!("el aparato: {:?}", e)),
        })?;
        let identidad = cabecera.identificador;
        if self.almacenes.iter().any(|a| matches!(&a.datos, Datos::Aparato { volumen, .. } if volumen.cabecera.identificador == identidad)) {
            return Err(fallo(Error::Ocupado, "ese almacén ya está agregado"));
        }
        let volumen = Volumen::nuevo(ap, cabecera, &self.clave, self.semilla).map_err(|e| fallo(e, "no se pudo abrir el almacén"))?;
        let capacidad = volumen.capacidad();
        let reserva = capacidad * u64::from(self.politica.reserva_descarga_milesimas) / 1000;
        let ofrecidas = capacidad - reserva;
        let mut ranuras = Vec::new();
        let largo = usize::try_from(ofrecidas).map_err(|_| fallo(Error::FueraDeRango, "demasiadas ranuras"))?;
        ranuras.try_reserve_exact(largo).map_err(|_| fallo(Error::SinMemoria, "sin memoria para las ranuras"))?;
        ranuras.resize(largo, None);
        let datos = Datos::Aparato { volumen: Box::new(volumen), ranuras, reserva, descargadas: 0 };
        self.crear_almacen(ofrecidas, prioridad, datos, de_memoria)
    }

    /// Antes de quitar un aparato: lo que la memoria comprimida tiene en él
    /// vuelve a la memoria, aunque pase del límite.
    fn traer_descargadas(&mut self, d: usize) -> u64 {
        let id = self.almacenes[d].id;
        let ahora = self.ahora_s();
        let mut perdidas = 0;
        for c in 0..self.almacenes.len() {
            let Datos::Comprimida(com) = &self.almacenes[c].datos else { continue };
            for tanda in com.descargadas_en(id).chunks(TANDA) {
                let ubicaciones: Vec<Ubicacion> = tanda.iter().map(|x| x.1).collect();
                let mut leidas = vec![0u8; tanda.len() * PAGINA];
                let Datos::Aparato { volumen, .. } = &mut self.almacenes[d].datos else { return perdidas };
                let resultados = volumen.cargar(&ubicaciones, &mut leidas);
                for (j, r) in resultados.into_iter().enumerate() {
                    let ranura = tanda[j].0;
                    let Ok(pagina) = <&Pagina>::try_from(&leidas[j * PAGINA..(j + 1) * PAGINA]) else { continue };
                    self.liberar_ranura(c, ranura);
                    let Datos::Comprimida(com) = &mut self.almacenes[c].datos else { break };
                    let bien = r.is_ok() && {
                        let mut trabajo = [0u8; PAGINA];
                        if let Some(p) = palabra_unica(pagina) {
                            com.poner_igual(ranura, p)
                        } else {
                            match com.comprimir(pagina, PAGINA - 1, &mut trabajo) {
                                Some(n) => com.poner(ranura, pagina, &trabajo[..n], ahora, false),
                                None => com.poner(ranura, pagina, pagina, ahora, false),
                            }
                        }
                    };
                    if !bien {
                        com.marcar_perdida(ranura);
                        perdidas += 1;
                    }
                    if let Err(f) = r {
                        self.decir_fallo(id, ranura, f);
                    }
                }
            }
        }
        perdidas
    }

    fn quitar(&mut self, id: u32, conexion: u64, peticion: u32) -> Result<(), Fallo> {
        let i = self.indice(id).ok_or_else(|| fallo(Error::NoEncontrado, format!("no hay un almacén {}", id)))?;
        if self.almacenes[i].retirando.is_some() {
            return Err(fallo(Error::Ocupado, "ese almacén ya se está quitando"));
        }
        // Se marca antes de traer: nada más se descarga en él.
        self.almacenes[i].retirando = Some(Espera { conexion, peticion });
        let resultado = (|| {
            if matches!(self.almacenes[i].datos, Datos::Aparato { .. }) {
                self.almacenes[i].perdidas = self.traer_descargadas(i);
            }
            let a = &self.almacenes[i];
            a.respaldo.retirar().map_err(|e| fallo(e, "RespaldoRetirar"))?;
            self.puerto
                .observar(&a.respaldo, CLAVE_RETIRADO + u64::from(id), senales::SENALADO, modo_espera::UNA_VEZ)
                .map_err(|e| fallo(e, "no se pudo esperar el fin de la retirada"))
        })();
        if resultado.is_err() {
            self.almacenes[i].retirando = None;
        }
        resultado
    }

    fn retirado(&mut self, id: u32) {
        // Lo que quede (soltar ranuras) antes de cerrar.
        self.atender_almacen(id);
        let Some(i) = self.indice(id) else { return };
        // Lo suyo que seguía descargado ya no hace falta.
        if let Datos::Comprimida(com) = &self.almacenes[i].datos {
            for r in 0..com.cuantas_entradas() {
                self.liberar_ranura(i, r);
            }
        }
        let a = self.almacenes.remove(i);
        let perdidas = a.perdidas + a.cuentas.fallos_cargar;
        self.anotar(format!("almacén {} quitado: {} páginas volvieron, {} perdidas", id, a.cuentas.cargadas, perdidas));
        if let Some(e) = a.retirando {
            self.responder(e.conexion, e.peticion, Ok((a.perdidas, 0, Vec::new())));
        }
    }

    fn info(&self, a: &Almacen) -> InfoAlmacen {
        let nucleo = a.respaldo.info().unwrap_or_default();
        let mut i = InfoAlmacen {
            id: a.id,
            prioridad: a.prioridad,
            retirando: u32::from(a.retirando.is_some()),
            ranuras: a.ofrecidas,
            ocupadas: nucleo.ocupadas,
            guardadas: a.cuentas.guardadas,
            cargadas: a.cuentas.cargadas,
            soltadas: a.cuentas.soltadas,
            fallos_guardar: a.cuentas.fallos_guardar,
            fallos_cargar: a.cuentas.fallos_cargar,
            ..InfoAlmacen::default()
        };
        match &a.datos {
            Datos::Comprimida(c) => {
                i.tipo = tipo_almacen::COMPRIMIDA;
                i.bytes = c.reserva.bytes();
                i.limite_bytes = self.limite_de(c);
                i.iguales = c.iguales;
                i.comprimidas = c.comprimidas;
                i.descargadas = c.descargadas;
            }
            Datos::Aparato { volumen, descargadas, .. } => {
                i.tipo = tipo_almacen::APARATO;
                i.bytes = volumen.usadas * PAGINA as u64;
                i.limite_bytes = volumen.capacidad() * PAGINA as u64;
                i.descargadas = *descargadas;
            }
        }
        i
    }

    fn manija(manijas: &mut Vec<ManijaRecibida>) -> Result<ManijaRecibida, Fallo> {
        manijas.pop().ok_or_else(|| fallo(Error::ArgumentoInvalido, "la petición no trae la manija"))
    }

    fn canal(manijas: &mut Vec<ManijaRecibida>) -> Result<Canal, Fallo> {
        let m = Self::manija(manijas)?;
        if m.tipo != Some(TipoObjeto::Canal) {
            return Err(fallo(Error::TipoIncorrecto, "la manija no es un canal"));
        }
        Ok(Canal::desde_manija(m.manija))
    }

    fn objetivo(m: ManijaRecibida) -> Result<Objetivo, Fallo> {
        match m.tipo {
            Some(TipoObjeto::Proceso) => Ok(Objetivo::Proceso(Proceso::desde_manija(m.manija))),
            Some(TipoObjeto::Grupo) => Ok(Objetivo::Grupo(Grupo::desde_manija(m.manija))),
            _ => Err(fallo(Error::TipoIncorrecto, "la manija no es un proceso ni un grupo")),
        }
    }

    fn operar(
        &mut self,
        p: &Peticion,
        cuerpo: &[u8],
        mut manijas: Vec<ManijaRecibida>,
        conexion: u64,
        peticion: u32,
    ) -> Result<Contestacion, Fallo> {
        let listo = |valor: u64| Ok(Some((valor, 0, Vec::new())));
        let preparar = p.opciones & opciones::PREPARAR != 0;
        let forzar = p.opciones & opciones::FORZAR != 0;
        match p.operacion {
            operacion::AGREGAR_COMPRIMIDA => listo(u64::from(self.agregar_comprimida(p.a, p.prioridad)?)),
            operacion::AGREGAR_MEMORIA => {
                let bytes = usize::try_from(p.a)
                    .ok()
                    .and_then(|m| m.checked_mul(1 << 20))
                    .filter(|&b| b > 0)
                    .ok_or_else(|| fallo(Error::ArgumentoInvalido, "los MiB no valen"))?;
                let mut datos = Vec::new();
                datos.try_reserve_exact(bytes).map_err(|_| fallo(Error::SinMemoria, "sin memoria para el aparato"))?;
                datos.resize(bytes, 0u8);
                let disco = DiscoMemoria::nuevo(datos, PAGINA).ok_or_else(|| fallo(Error::Interno, "DiscoMemoria"))?;
                listo(u64::from(self.agregar_aparato(Box::new(disco), true, true, p.prioridad, true)?))
            }
            operacion::AGREGAR_DISCO => {
                let cliente = disco::Cliente::nuevo(Self::canal(&mut manijas)?);
                let numero = p.a as u32;
                let particion = (p.b != u64::MAX).then_some(p.b as u32);
                let objetivo = disco::Objetivo { disco: numero, particion };
                let sector = cliente.tamano_sector(numero).map_err(|e| fallo(e, "disco: LISTAR"))?;
                let total = cliente
                    .bloques(objetivo)
                    .map(|b| b.cantidad_bloques())
                    .map_err(|e| fallo(e, "disco: el disco o la partición"))?;
                let cantidad = if p.d == 0 { total.saturating_sub(p.c) } else { p.d };
                if p.c.checked_add(cantidad).is_none_or(|fin| fin > total) {
                    return Err(fallo(Error::FueraDeRango, format!("el rango pasa de los {} sectores", total)));
                }
                let rango = RangoDisco { cliente, objetivo, desde: p.c, cantidad, sector: sector as usize };
                listo(u64::from(self.agregar_aparato(Box::new(rango), preparar, forzar, p.prioridad, false)?))
            }
            operacion::AGREGAR_USB => {
                let cliente = usb::Cliente::nuevo(Self::canal(&mut manijas)?);
                let rango = RangoUsb { cliente, id: p.a as u32, tamano: p.b as u32, desde: p.c, cantidad: p.d };
                listo(u64::from(self.agregar_aparato(Box::new(rango), preparar, forzar, p.prioridad, false)?))
            }
            operacion::QUITAR => {
                self.quitar(p.id, conexion, peticion)?;
                Ok(None)
            }
            operacion::POLITICA => Ok(Some((0, 1, bytes_de(&self.politica).to_vec()))),
            operacion::FIJAR_POLITICA => {
                let nueva = leer::<Politica>(cuerpo).map_err(|e| fallo(e, "la política llegó corta"))?;
                if let Some(que) = nueva.invalida() {
                    return Err(fallo(Error::ArgumentoInvalido, que));
                }
                self.recursos
                    .respaldo
                    .respaldo_politica(&nueva.del_nucleo())
                    .map_err(|e| fallo(e, "RespaldoPolitica"))?;
                self.politica = nueva;
                self.critica_desde = None;
                self.anotar(format!("política nueva: {:?}", nueva));
                listo(0)
            }
            operacion::ALMACENES => {
                let mut v = Vec::new();
                for a in &self.almacenes {
                    v.extend_from_slice(bytes_de(&self.info(a)));
                }
                Ok(Some((0, self.almacenes.len() as u32, v)))
            }
            operacion::EXCLUIR => {
                let Objetivo::Proceso(proceso) = Self::objetivo(Self::manija(&mut manijas)?)? else {
                    return Err(fallo(Error::TipoIncorrecto, "solo se excluyen procesos"));
                };
                let excluir = p.opciones & opciones::EXCLUIR != 0;
                self.recursos.respaldo.respaldo_excluir(&proceso, excluir).map_err(|e| fallo(e, "RespaldoExcluir"))?;
                let id = proceso.id().map_err(|e| fallo(e, "identificador del proceso"))?;
                self.excluidos.retain(|&x| x != id);
                if excluir {
                    self.excluidos.push(id);
                }
                self.anotar(format!("proceso {} {}", id, if excluir { "excluido" } else { "ya no está excluido" }));
                listo(0)
            }
            operacion::EXPULSAR => {
                let r = &self.recursos.respaldo;
                let pedidas = match manijas.pop().map(Self::objetivo).transpose()? {
                    Some(Objetivo::Proceso(pr)) => r.respaldo_expulsar_proceso(&pr, p.a),
                    Some(Objetivo::Grupo(g)) => r.respaldo_expulsar_grupo(&g, p.a),
                    None => r.respaldo_expulsar_todos(p.a),
                }
                .map_err(|e| fallo(e, "RespaldoExpulsar"))?;
                listo(pedidas)
            }
            operacion::VIGILAR => {
                let objetivo = Self::objetivo(Self::manija(&mut manijas)?)?;
                let numero = self.siguiente_vigilado;
                self.siguiente_vigilado += 1;
                let nombre = String::from_utf8_lossy(&cuerpo[..cuerpo.len().min(48)]).into_owned();
                let excluido = p.opciones & opciones::EXCLUIR != 0;
                self.vigilados.push(Vigilado { numero, nombre, excluido, objetivo });
                listo(u64::from(numero))
            }
            operacion::DEJAR_DE_VIGILAR => {
                let antes = self.vigilados.len();
                self.vigilados.retain(|v| v.numero != p.id);
                if self.vigilados.len() == antes {
                    return Err(fallo(Error::NoEncontrado, "no se vigilaba"));
                }
                listo(0)
            }
            operacion::LIMITE_GRUPO => {
                let Objetivo::Grupo(grupo) = Self::objetivo(Self::manija(&mut manijas)?)? else {
                    return Err(fallo(Error::TipoIncorrecto, "el límite es de un grupo"));
                };
                let id = grupo.info_grupo().map_err(|e| fallo(e, "GrupoInfo"))?.id;
                self.limites.retain(|l| l.id != id);
                if p.a != 0 {
                    self.limites.push(LimiteGrupo { id, grupo, bytes: p.a });
                }
                listo(0)
            }
            operacion::DECISIONES => {
                let mut texto = String::new();
                for d in &self.decisiones {
                    texto.push_str(d);
                    texto.push('\n');
                }
                // Si no caben todas, las últimas.
                let mut desde = texto.len().saturating_sub(MAX_TEXTO);
                while !texto.is_char_boundary(desde) {
                    desde += 1;
                }
                Ok(Some((0, 0, texto.as_bytes()[desde..].to_vec())))
            }
            operacion::DESCARGAR => {
                let i = self
                    .indice(p.id)
                    .filter(|&i| matches!(self.almacenes[i].datos, Datos::Comprimida(_)))
                    .ok_or_else(|| fallo(Error::NoEncontrado, "no hay una memoria comprimida con ese id"))?;
                if self.destino_descarga().is_none() {
                    return Err(fallo(Error::NoEncontrado, "no hay un aparato con lugar para descargar"));
                }
                let mut hechas = 0;
                while hechas < p.a {
                    let n = self.descargar_frias(i, (p.a - hechas).min(TANDA as u64) as usize, None);
                    if n == 0 {
                        break;
                    }
                    hechas += n;
                }
                listo(hechas)
            }
            operacion::PROVOCAR_FALLO => {
                let i = self.indice(p.id).ok_or_else(|| fallo(Error::NoEncontrado, "no hay ese almacén"))?;
                if !self.almacenes[i].de_memoria {
                    return Err(fallo(Error::SinDerechos, "solo se provocan fallos en un almacén de la memoria"));
                }
                self.almacenes[i].marca = Some(p.a);
                listo(0)
            }
            operacion::CONECTAR => {
                let canal = Self::canal(&mut manijas)?;
                self.conectar(canal).map_err(|e| fallo(e, "no se pudo atender la conexión"))?;
                listo(0)
            }
            operacion::SUSCRIBIR => {
                let canal = Self::canal(&mut manijas)?;
                self.suscriptores.push(nv::canal::Buzon::nuevo(canal));
                listo(0)
            }
            operacion::ENERGIA => {
                let informe = self.energia.as_ref().map(Oyente::informe).unwrap_or_default();
                Ok(Some((0, 0, informe.a_bytes().to_vec())))
            }
            otra => Err(fallo(Error::NoSoportado, format!("la operación {} no existe", otra))),
        }
    }

    fn conectar(&mut self, canal: Canal) -> Result<(), Error> {
        let clave = CLAVE_CONEXION + self.siguiente_conexion;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_conexion += 1;
        self.conexiones.push(Conexion { clave, canal });
        Ok(())
    }

    fn responder(&mut self, conexion: u64, peticion: u32, r: Result<(u64, u32, Vec<u8>), Fallo>) {
        let Some(c) = self.conexiones.iter().find(|c| c.clave == conexion) else { return };
        let (cabecera, cuerpo) = match r {
            Ok((valor, cantidad, cuerpo)) => (Respuesta { estado: 0, cantidad, valor }, cuerpo),
            Err((e, texto)) => (Respuesta { estado: -(e as i32), cantidad: 0, valor: 0 }, texto.into_bytes()),
        };
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + cuerpo.len());
        bytes.extend_from_slice(bytes_de(&cabecera));
        bytes.extend_from_slice(&cuerpo);
        if let Err(e) = c.canal.responder(peticion, &bytes) {
            eprintln!("respaldo: no se pudo responder: {} ({:?})", e.nombre(), e);
        }
    }

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            let Some(i) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
            let PeticionCanal { id, datos, manijas } = match self.conexiones[i].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(e) => {
                    if e != Error::ParCerrado {
                        eprintln!("respaldo: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    }
                    self.conexiones.remove(i);
                    let _ = self.puerto.cancelar_espera(clave);
                    return;
                }
            };
            let r = match leer::<Peticion>(&datos) {
                Ok(p) => self.operar(&p, &datos[size_of::<Peticion>()..], manijas, clave, id),
                Err(e) => Err(fallo(e, "la petición es más corta que su cabecera")),
            };
            match r {
                Ok(Some(c)) => self.responder(clave, id, Ok(c)),
                Ok(None) => {}
                Err(f) => self.responder(clave, id, Err(f)),
            }
        }
    }

    fn atender_energia(&mut self) {
        let Some(mascara) = self.energia.as_ref().map(Oyente::leer) else { return };
        if mascara & SUSPENDIENDO != 0 {
            for i in 0..self.almacenes.len() {
                if let Datos::Aparato { volumen, .. } = &mut self.almacenes[i].datos {
                    if let Err(e) = volumen.vaciar() {
                        self.anotar(format!("al suspender, vaciar un aparato: {:?}", e));
                    }
                }
            }
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & REANUDADO != 0 {
            let mut fallidos = false;
            for i in 0..self.almacenes.len() {
                let id = self.almacenes[i].id;
                if let Datos::Aparato { volumen, .. } = &mut self.almacenes[i].datos {
                    if !volumen.sigue_ahi() {
                        fallidos = true;
                        self.avisar(format!("tras reanudar, el almacén {} no tiene su cabecera: lo que guardaba puede haberse perdido", id));
                    }
                }
            }
            if let Some(o) = &self.energia {
                o.anotar_reanudado(false, fallidos);
            }
        }
    }

    /// Límites por grupo.
    fn aplicar_limites(&mut self) {
        let r = &self.recursos.respaldo;
        self.limites.retain(|l| match l.grupo.info_grupo() {
            Ok(i) => {
                if i.memoria > l.bytes {
                    let _ = r.respaldo_expulsar_grupo(&l.grupo, (i.memoria - l.bytes).div_ceil(PAGINA as u64));
                }
                true
            }
            Err(_) => false,
        });
    }

    /// Lo frío de la memoria comprimida pasa al aparato cuando se llena (o por edad).
    fn aplicar_descarga(&mut self) {
        let ahora = self.ahora_s();
        for c in 0..self.almacenes.len() {
            let Datos::Comprimida(com) = &self.almacenes[c].datos else { continue };
            if self.almacenes[c].retirando.is_some() {
                continue;
            }
            let limite = self.limite_de(com);
            if com.reserva.bytes() > limite / 1000 * u64::from(self.politica.descargar_desde_milesimas) {
                let hasta = limite / 1000 * u64::from(self.politica.descargar_hasta_milesimas);
                while matches!(&self.almacenes[c].datos, Datos::Comprimida(x) if x.reserva.bytes() > hasta) {
                    if self.descargar_frias(c, TANDA, None) == 0 {
                        break;
                    }
                }
            } else if self.politica.descargar_inactivas_s != 0 {
                if let Some(antes) = ahora.checked_sub(self.politica.descargar_inactivas_s) {
                    self.descargar_frias(c, TANDA, Some(antes));
                }
            }
        }
    }

    /// Memoria crítica: avisar y, pasada la gracia, terminar al que más ocupa.
    fn aplicar_critica(&mut self) {
        if self.politica.accion_critica == accion::NADA {
            return;
        }
        let Some(m) = self.recursos.mediciones.as_ref().and_then(|r| r.mediciones_sistema().ok()) else { return };
        let disponible = m.memoria_libre.saturating_add(m.memoria_recuperable);
        if disponible >= m.memoria_total / 1000 * u64::from(self.politica.critico_milesimas) {
            self.critica_desde = None;
            return;
        }
        let Some(desde) = self.critica_desde else {
            self.critica_desde = Some(Instante::ahora());
            self.avisar(format!(
                "memoria crítica: {} bytes libres o recuperables de {} (umbral {} milésimas)",
                disponible, m.memoria_total, self.politica.critico_milesimas
            ));
            return;
        };
        if self.politica.accion_critica != accion::TERMINAR_MAYOR
            || desde.transcurrido().como_ns() < u64::from(self.politica.gracia_ms) * 1_000_000
        {
            return;
        }
        self.critica_desde = Some(Instante::ahora());
        let mut lista = String::new();
        let mut mayor: Option<(usize, u64)> = None;
        for (i, v) in self.vigilados.iter().enumerate() {
            let Some(bytes) = v.objetivo.bytes() else { continue };
            let excluido = v.excluido
                || matches!(&v.objetivo, Objetivo::Proceso(p) if p.id().is_ok_and(|id| self.excluidos.contains(&id)));
            lista.push_str(&format!(" «{}» {} bytes{};", v.nombre, bytes, if excluido { " (excluido)" } else { "" }));
            if !excluido && mayor.is_none_or(|(_, b)| bytes > b) {
                mayor = Some((i, bytes));
            }
        }
        let Some((i, bytes)) = mayor else {
            self.anotar(format!("memoria crítica y nadie a quien terminar. Candidatos:{}", lista));
            return;
        };
        let v = self.vigilados.remove(i);
        let codigo = -(Error::SinMemoria as i64);
        let r = match &v.objetivo {
            Objetivo::Proceso(p) => p.terminar(codigo),
            Objetivo::Grupo(g) => g.terminar(codigo),
        };
        self.avisar(format!(
            "memoria crítica: se termina «{}», el que más ocupa ({} bytes): {:?}. Candidatos:{}",
            v.nombre, bytes, r, lista
        ));
    }

    fn periodico(&mut self) {
        if Instante::ahora() < self.proximo {
            return;
        }
        self.proximo = Instante::ahora().mas(RITMO);
        if !self.almacenes.is_empty() {
            self.aplicar_limites();
            self.aplicar_descarga();
        }
        self.aplicar_critica();
    }

    fn atender(&mut self) -> i64 {
        loop {
            let ocioso = self.almacenes.is_empty() && self.vigilados.is_empty();
            let plazo = if ocioso { PLAZO_INFINITO } else { plazo_en(RITMO) };
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_SALIDA, self.suscriptores.iter_mut());
            match self.puerto.esperar_varios(64, plazo) {
                Ok(paquetes) => {
                    for q in paquetes {
                        match q.tipo {
                            paquete::RESPALDO => self.atender_almacen(q.clave as u32),
                            paquete::SENAL if q.clave == CLAVE_ENERGIA => self.atender_energia(),
                            paquete::SENAL if q.clave >= CLAVE_RETIRADO => self.retirado((q.clave - CLAVE_RETIRADO) as u32),
                            paquete::SENAL => self.atender_conexion(q.clave),
                            _ => {}
                        }
                    }
                }
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
                Err(e) => {
                    eprintln!("respaldo: PuertoEsperar: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            }
            self.periodico();
        }
    }
}

fn preparar_servicio(canal: Canal, recursos: Recursos) -> Result<Servicio, (&'static str, Error)> {
    let puerto = Puerto::crear().map_err(|e| ("PuertoCrear", e))?;
    let mut clave = [0u8; 64];
    nv::llamada::azar_obtener(&mut clave).map_err(|e| ("AzarObtener", e))?;
    let mut semilla = [0u8; 8];
    nv::llamada::azar_obtener(&mut semilla).map_err(|e| ("AzarObtener", e))?;
    let energia = match nv::energia::oyente("respaldo") {
        Ok(o) => {
            puerto
                .observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL)
                .map_err(|e| ("observar la energía", e))?;
            Some(o)
        }
        Err(e) => {
            eprintln!("respaldo: no oye los eventos de energía: {} ({:?})", e.nombre(), e);
            None
        }
    };
    let mut s = Servicio {
        puerto,
        recursos,
        politica: Politica::default(),
        almacenes: Vec::new(),
        conexiones: Vec::new(),
        suscriptores: Vec::new(),
        vigilados: Vec::new(),
        limites: Vec::new(),
        excluidos: Vec::new(),
        decisiones: VecDeque::new(),
        energia,
        clave,
        semilla: u64::from_le_bytes(semilla),
        siguiente_id: 1,
        siguiente_conexion: 0,
        siguiente_vigilado: 1,
        critica_desde: None,
        arranque: Instante::ahora(),
        proximo: Instante::ahora(),
        // Los búferes de los pedidos se reservan ya: no se pide memoria cuando falta.
        entrada: vec![0u8; LOTE * PAGINA],
        salida: vec![0u8; LOTE * PAGINA],
    };
    s.conectar(canal).map_err(|e| ("observar el canal", e))?;
    Ok(s)
}

/// Corre el servicio en el hilo que lo llama.
pub fn servir(canal: Canal, recursos: Recursos) -> i64 {
    match preparar_servicio(canal, recursos) {
        Ok(mut s) => s.atender(),
        Err((que, e)) => {
            eprintln!("respaldo: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}
