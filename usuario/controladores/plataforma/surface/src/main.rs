//! Las Surface por el Surface Aggregator (`MSHW0084`), un controlador embebido
//! que habla por puerto serie: baterías y corriente (en las de séptima
//! generación en adelante no salen por el ACPI), perfil de rendimiento,
//! temperaturas, ventilador, el modo tableta por la funda o la postura, el
//! desacople de la base de las Book y, publicados como aparatos HID, el teclado
//! y el panel táctil que van por el SAM (y el portalápiz y los sensores),
//! por los que se pregunta de a uno después de arrancar; y la línea con que el
//! SAM despierta al equipo. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

mod aparatos;
mod sam;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::manija::Interrupcion;
use biblioteca::tiempo::monotonico;
use controlador::avisos::Avisos;
use controlador::buses::acpi::Recurso;
use controlador::buses::serie::PuertoSerie;
use controlador::familias::plataforma::{
    Bateria, Clase, ControladorPlataforma, EstadoCarga, Hijo, Lectura, Novedad, Orden, Perfil, Plataforma, Respuesta,
    Soltar, Suceso, Tecla, UnidadCarga,
};
use controlador::modulo::Diario;
use controlador::remoto::hid::PedidoHid;
use controlador::{Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, codigo_de, giro, le16, le32, no_admite, perfiles, sensor, suceso};

use aparatos::Aparato;
use sam::{Destino, Mensaje, Sam};

controlador::modulo! {
    nombre: "ctl-plataforma-surface",
    familia: Plataforma,
    reglas: &[Regla::acpi("MSHW0084")],
    firmware: &[],
    iniciar: iniciar,
}

// Categorías.
const SISTEMA: u8 = 0x01;
const BATERIA: u8 = 0x02;
const TERMICA: u8 = 0x03;
const VENTILADOR: u8 = 0x05;
const FUNDA: u8 = 0x0e;
const DESACOPLE: u8 = 0x11;
const POSTURA: u8 = 0x26;
/// El bus con que se publican el teclado y el panel.
const BUS: &str = "sam-hid";
const INFORMES_EN_COLA: usize = 128;
const EL_SAM: u8 = 0x01;
const EL_TECLADO: u8 = 0x02;
/// Los aparatos que puede llevar cada uno: teclado, panel y portalápiz; los
/// sensores solo cuelgan del SAM.
const INSTANCIAS: [u8; 3] = [1, 3, 2];
const SENSORES: u8 = 6;
/// Entre una pregunta por un aparato y la siguiente.
const PAUSA_ENTRE_PREGUNTAS_NS: i64 = 10_000_000;
/// El aviso de la línea de despertar (`AVISO` es el del puerto serie).
const DESPERTADOR: u32 = AVISO + 1;

const fn destino(categoria: u8, quien: u8, instancia: u8, orden: u8) -> Destino {
    Destino { categoria, quien, instancia, orden }
}

const VERSION: Destino = destino(SISTEMA, EL_SAM, 0, 0x13);
const PANTALLA_APAGADA: Destino = destino(SISTEMA, EL_SAM, 0, 0x15);
const PANTALLA_ENCENDIDA: Destino = destino(SISTEMA, EL_SAM, 0, 0x16);
const SALIR_DE_D0: Destino = destino(SISTEMA, EL_SAM, 0, 0x33);
const ENTRAR_EN_D0: Destino = destino(SISTEMA, EL_SAM, 0, 0x34);
const CORRIENTE: Destino = destino(BATERIA, EL_SAM, 1, 0x0d);
const LEER_PERFIL: Destino = destino(TERMICA, EL_SAM, 0, 0x02);
const FIJAR_PERFIL: Destino = destino(TERMICA, EL_SAM, 0, 0x03);
const HAY_SENSORES: Destino = destino(TERMICA, EL_SAM, 0, 0x04);
const GIRO: Destino = destino(VENTILADOR, EL_SAM, 1, 0x01);
const PERFIL_DE_VENTILADOR: Destino = destino(VENTILADOR, EL_SAM, 1, 0x0e);
const ESTADO_DE_FUNDA: Destino = destino(FUNDA, EL_SAM, 0, 0x1d);
const CAMBIO_DE_FUNDA: u8 = 0x1d;
const FUENTES_DE_POSTURA: Destino = destino(POSTURA, EL_SAM, 0, 0x01);
const LEER_POSTURA: Destino = destino(POSTURA, EL_SAM, 0, 0x02);
const CAMBIO_DE_POSTURA: u8 = 0x03;
const CONFIRMAR_DESACOPLE: Destino = destino(DESACOPLE, EL_SAM, 0, 0x09);
const PEDIR_DESACOPLE: Destino = destino(DESACOPLE, EL_SAM, 0, 0x08);
const CANCELAR_DESACOPLE: Destino = destino(DESACOPLE, EL_SAM, 0, 0x0b);
/// Mientras no se confirma hay que decirle que se sigue en ello.
const LATIDO_DE_DESACOPLE: Destino = destino(DESACOPLE, EL_SAM, 0, 0x0a);
const PERIODO_DE_LATIDO_NS: i64 = 2_500_000_000;
/// Lo que se espera a que el sistema conteste que soltó todo.
const PLAZO_DE_SOLTAR_NS: i64 = 60_000_000_000;
const ESTADO_DE_BASE: Destino = destino(DESACOPLE, EL_SAM, 0, 0x0c);
const ESTADO_DEL_PESTILLO: Destino = destino(DESACOPLE, EL_SAM, 0, 0x11);
const SUCESO_DE_CONEXION: u8 = 0x0c;
const SUCESO_DE_PEDIDO: u8 = 0x0e;
const SUCESO_DE_CANCELADO: u8 = 0x0f;
const SUCESO_DEL_PESTILLO: u8 = 0x11;

/// El perfil, su código térmico y el de su ventilador.
const DE_PERFIL: [(Perfil, u32); 4] = [
    (Perfil::BajoConsumo, 2),
    (Perfil::Equilibrado, 1),
    (Perfil::EquilibradoRendimiento, 3),
    (Perfil::Rendimiento, 4),
];
const fn de_ventilador(termico: u32) -> u8 {
    match termico {
        1 => 2,
        2 => 1,
        otro => otro as u8,
    }
}

/// La funda cuenta como tableta si no está, o está plegada o como libro.
fn como_tableta(estado: u8) -> Option<bool> {
    match estado {
        // Sin funda, plegada como atril, doblada atrás y como libro.
        0x01 | 0x04 | 0x05 | 0x06 => Some(true),
        // Cerrada sobre la pantalla y como portátil.
        0x02 | 0x03 => Some(false),
        _ => None,
    }
}

/// Por quién se piden los sucesos de algo.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Registro {
    Sam,
    /// El del controlador del teclado: la batería de la base.
    Kip,
    /// El extendido, el de los aparatos HID, según quién los lleva.
    Extendido(u8),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Escucha {
    registro: Registro,
    categoria: u8,
    instancia: u8,
    /// 1: con acuse.
    banderas: u8,
}

impl Escucha {
    const fn del_sam(categoria: u8) -> Escucha {
        Escucha { registro: Registro::Sam, categoria, instancia: 0, banderas: 1 }
    }

    fn de_aparato(a: &Aparato) -> Escucha {
        let registro = if a.viejo { Registro::Sam } else { Registro::Extendido(a.quien) };
        Escucha { registro, categoria: a.categoria(), instancia: a.instancia, banderas: 0 }
    }
}

#[derive(Clone, Copy)]
enum Clave {
    /// Quién la lleva.
    Bateria(u8),
    Corriente,
    Perfil,
    Temperatura(u8),
    Giro,
    Teclas,
    Desacople,
}

struct Surface {
    sam: Sam,
    partes: Partes<Clave>,
    con_ventilador: bool,
    /// Los sucesos pedidos.
    escuchadas: Vec<Escucha>,
    aparatos: Vec<Aparato>,
    /// Informes de entrada por repartir, cada uno con su aparato.
    informes: Vec<(u16, Vec<u8>)>,
    /// La funda o la base cambiaron: hay que mirar qué aparatos quedan.
    rebuscar: bool,
    /// Si el equipo dice su postura; si no, vale la funda.
    con_postura: bool,
    funda_puesta: Option<bool>,
    /// Aparatos por los que falta preguntar: quién, cuál y si con las órdenes
    /// viejas. Se hace de a uno para no detener el arranque.
    por_probar: VecDeque<(u8, u8, bool)>,
    proxima_prueba: i64,
    /// La línea con que el SAM avisa de que tiene algo estando en reposo. Se
    /// deja sin confirmar (tapada) salvo mientras el equipo duerme.
    despertador: Option<Interrupcion>,
    /// Un desacople pedido y sin confirmar: hasta cuándo se espera y cuándo
    /// toca el próximo latido.
    desacople: Option<(i64, i64)>,
    /// Lo que decir en la próxima vuelta.
    por_decir: Vec<Suceso>,
}

impl Surface {
    fn entero(&mut self, a: Destino) -> Result<u32, Fallo> {
        let r = self.sam.pedir(a, &[], true)?;
        le32(&r, 0).ok_or_else(|| Fallo::protocolo("respuesta corta del SAM"))
    }

    /// `_STA` de la batería, `_BIX` y `_BST`, como en el ACPI.
    fn bateria(&mut self, quien: u8) -> Result<Bateria, Fallo> {
        let estado = self.entero(destino(BATERIA, quien, 1, 0x01))?;
        if estado & 0x10 == 0 {
            return Ok(Bateria::default());
        }
        let bix = self.sam.pedir(destino(BATERIA, quien, 1, 0x02), &[], true)?;
        let bst = self.sam.pedir(destino(BATERIA, quien, 1, 0x03), &[], true)?;
        if bix.len() < 119 || bst.len() < 16 {
            return Err(Fallo::protocolo("datos de batería cortos"));
        }
        // `_BIX`: un byte de revisión y detrás palabras de 32 bits.
        let palabra = |i: usize| le32(&bix, 1 + 4 * i).filter(|v| *v != u32::MAX);
        let ahora = |i: usize| le32(&bst, 4 * i).filter(|v| *v != u32::MAX);
        let texto = |desde: usize, largo: usize| {
            let t = bix.get(desde..desde + largo).unwrap_or(&[]);
            String::from_utf8_lossy(t.split(|b| *b == 0).next().unwrap_or(&[])).into_owned()
        };
        let bits = ahora(0).unwrap_or(0);
        Ok(Bateria {
            presente: true,
            estado: if bits & 1 != 0 {
                EstadoCarga::Descargando
            } else if bits & 2 != 0 {
                EstadoCarga::Cargando
            } else {
                EstadoCarga::Quieta
            },
            critica: bits & 4 != 0,
            unidad: if palabra(0) == Some(1) { UnidadCarga::MiliAmperioHora } else { UnidadCarga::MiliVatioHora },
            diseno: palabra(1),
            llena: palabra(2),
            restante: ahora(2),
            tasa: ahora(1),
            tension_mv: ahora(3),
            tension_diseno_mv: palabra(4),
            aviso: palabra(5),
            bajo: palabra(6),
            ciclos: palabra(7),
            temperatura_mc: None,
            modelo: texto(61, 21),
            serie: texto(82, 11),
            quimica: texto(93, 5),
            fabricante: texto(98, 21),
        })
    }

    fn escuchar(&mut self, e: Escucha, si: bool) -> Result<(), Fallo> {
        let (categoria, quien, pedir, dejar) = match e.registro {
            Registro::Sam => (SISTEMA, EL_SAM, 0x0b, 0x0c),
            Registro::Kip => (FUNDA, EL_TECLADO, 0x27, 0x28),
            Registro::Extendido(quien) => (0x21, quien, 0x01, 0x02),
        };
        // Categoría, banderas, número de sus sucesos (el de la categoría, en 16
        // bits) e instancia.
        let carga = [e.categoria, e.banderas, e.categoria, 0, e.instancia];
        let r = self.sam.pedir(destino(categoria, quien, 0, if si { pedir } else { dejar }), &carga, true)?;
        match r.first() {
            Some(0) => Ok(()),
            otro => Err(Fallo::protocolo(format!("el SAM contestó {:?} al pedir sus sucesos", otro))),
        }
    }

    /// Pide unos sucesos y los recuerda para volver a pedirlos al despertar.
    fn atar(&mut self, e: Escucha) -> Result<(), Fallo> {
        if !self.escuchadas.contains(&e) {
            self.escuchar(e, true)?;
            self.escuchadas.push(e);
        }
        Ok(())
    }

    /// Pregunta por un aparato y, si está, lo suma.
    fn probar(&mut self, quien: u8, instancia: u8, viejo: bool, diario: &mut Diario) {
        match Aparato::buscar(&mut self.sam, quien, instancia, viejo) {
            Ok(a) => {
                diario.anotar(format!("{} por el SAM ({}/{})", a.nombre(), quien, instancia));
                self.aparatos.push(a);
            }
            Err(f) => diario.anotar(format!("aparato {}/{} del SAM: {}", quien, instancia, f)),
        }
    }

    /// La siguiente pregunta pendiente. Al acabar, si no apareció un teclado,
    /// queda el de las Laptop 1 y 2.
    fn probar_siguiente(&mut self, diario: &mut Diario) {
        let Some((quien, instancia, viejo)) = self.por_probar.pop_front() else { return };
        self.probar(quien, instancia, viejo, diario);
        if self.por_probar.is_empty() && !viejo && !self.aparatos.iter().any(|a| a.instancia == 1) {
            self.por_probar.push_back((EL_TECLADO, 0, true));
        }
        self.proxima_prueba = monotonico().saturating_add(PAUSA_ENTRE_PREGUNTAS_NS);
    }

    fn rebuscar(&mut self, diario: &mut Diario) {
        let antes: Vec<Aparato> = core::mem::take(&mut self.aparatos);
        let (de_la_base, resto): (Vec<_>, Vec<_>) = antes.into_iter().partition(|a| a.quien == EL_TECLADO && !a.viejo);
        self.aparatos = resto;
        self.por_probar.retain(|(quien, ..)| *quien != EL_TECLADO);
        for instancia in INSTANCIAS {
            self.probar(EL_TECLADO, instancia, false, diario);
        }
        for viejo in de_la_base {
            let e = Escucha::de_aparato(&viejo);
            self.escuchadas.retain(|x| *x != e);
            // Sigue publicado y quien lo tomó no se entera: se vuelven a pedir.
            if viejo.escuchado
                && let Some(i) = self.aparatos.iter().position(|a| a.id() == viejo.id())
            {
                match self.atar(e) {
                    Ok(()) => self.aparatos[i].escuchado = true,
                    Err(f) => diario.avisar(format!("sucesos de {}: {}", viejo.nombre(), f)),
                }
            }
        }
    }

    /// Saca de la cola los informes de entrada de los aparatos.
    fn repartir(&mut self) {
        let cola: Vec<Mensaje> = self.sam.sucesos.drain(..).collect();
        for m in cola {
            match self.aparatos.iter().find(|a| a.es_informe(&m)) {
                Some(a) if self.informes.len() < INFORMES_EN_COLA => self.informes.push((a.id(), m.datos)),
                Some(_) => {}
                None => self.sam.sucesos.push_back(m),
            }
        }
    }

    fn en_tableta(&mut self) -> Result<bool, Fallo> {
        let r = self.sam.pedir(FUENTES_DE_POSTURA, &[], true)?;
        let fuente = le32(&r, 0).filter(|n| *n != 0).and(le32(&r, 4));
        let fuente = fuente.ok_or_else(|| Fallo::no_soportado("sin fuentes de postura"))?;
        let r = self.sam.pedir(LEER_POSTURA, &fuente.to_le_bytes(), true)?;
        let postura = le32(&r, 0).ok_or_else(|| Fallo::protocolo("postura corta"))?;
        match (fuente, postura) {
            // La funda.
            (0, p) => u8::try_from(p).ok().and_then(como_tableta),
            // La bisagra de las Laptop Studio: cerrada, portátil, pizarra y tableta.
            (3, 0 | 1) => Some(false),
            (3, 2 | 3) => Some(true),
            _ => None,
        }
        .ok_or_else(|| Fallo::protocolo(format!("postura {} de la fuente {} desconocida", postura, fuente)))
    }

    /// Avisa de que el equipo está en uso o deja de estarlo.
    fn avisar_energia(&mut self, ordenes: [Destino; 2], diario: &mut Diario) {
        for o in ordenes {
            if let Err(f) = self.sam.pedir(o, &[], true) {
                diario.avisar(format!("aviso de energía {:#04x}: {}", o.orden, f));
            }
        }
    }

    fn cambian(&self, v: &mut Vec<Suceso>, cuales: fn(&Clave) -> bool) {
        for i in 0..self.partes.cuantas() {
            if self.partes.clave(i).as_ref().is_some_and(cuales) {
                v.push(suceso(i, Novedad::Cambio));
            }
        }
    }

    /// Un suceso de la parte del desacople.
    fn decir(&self, v: &mut Vec<Suceso>, que: Novedad) {
        if let Some(p) = self.partes.primera(Clase::Interruptor) {
            v.push(suceso(p, que));
        }
    }

    /// Lo que contestó el sistema al pedirle que suelte la base.
    fn soltado(&mut self, en_uso: &[String]) -> Result<(), Fallo> {
        if self.desacople.take().is_none() {
            return Err(Fallo::no_soportado("no hay un desacople esperando"));
        }
        if en_uso.is_empty() {
            // El teclado de la base se retira antes de soltarla.
            self.aparatos.retain(|a| a.quien != EL_TECLADO || a.viejo);
            self.sam.pedir(CONFIRMAR_DESACOPLE, &[], false)?;
        } else {
            self.sam.pedir(CANCELAR_DESACOPLE, &[], false)?;
            let mut v = Vec::new();
            self.decir(&mut v, Novedad::Fallo(format!("la base no se suelta: {}", en_uso.join("; "))));
            self.por_decir.append(&mut v);
        }
        // Para que se publique y se diga en la vuelta siguiente.
        self.proxima_prueba = 0;
        Ok(())
    }

    fn latir(&mut self, v: &mut Vec<Suceso>, diario: &mut Diario) {
        let Some((plazo, latido)) = self.desacople else { return };
        let ahora = monotonico();
        if ahora >= plazo {
            self.desacople = None;
            if let Err(f) = self.sam.pedir(CANCELAR_DESACOPLE, &[], false) {
                diario.avisar(format!("cancelar el desacople: {}", f));
            }
            self.decir(v, Novedad::Fallo("la base no se suelta: el sistema no confirmó que lo suyo esté desmontado".into()));
        } else if ahora >= latido {
            if let Err(f) = self.sam.pedir(LATIDO_DE_DESACOPLE, &[], false) {
                diario.avisar(format!("latido del desacople: {}", f));
            }
            self.desacople = Some((plazo, ahora.saturating_add(PERIODO_DE_LATIDO_NS)));
        }
    }

    fn modo(&self, v: &mut Vec<Suceso>, tableta: bool) {
        if let Some(p) = self.partes.primera(Clase::Teclas) {
            v.push(suceso(p, Novedad::Tecla(Tecla::ModoTableta(tableta))));
        }
    }

    fn contar(&mut self, diario: &mut Diario) -> Vec<Suceso> {
        let mut v = Vec::new();
        self.repartir();
        while let Some(m) = self.sam.sucesos.pop_front() {
            match (m.categoria, m.orden) {
                (FUNDA, CAMBIO_DE_FUNDA) => {
                    let Some(estado) = m.datos.first().copied() else { continue };
                    let puesta = estado != 0x01;
                    if self.funda_puesta.replace(puesta) != Some(puesta) {
                        self.rebuscar = true;
                    }
                    if !self.con_postura
                        && let Some(t) = como_tableta(estado)
                    {
                        self.modo(&mut v, t);
                    }
                }
                (POSTURA, CAMBIO_DE_POSTURA) => match self.en_tableta() {
                    Ok(t) => self.modo(&mut v, t),
                    Err(f) => diario.avisar(format!("postura: {}", f)),
                },
                // Se pidió soltar la base (su botón o la orden): antes de
                // confirmar, el sistema desmonta lo que hay en ella.
                (DESACOPLE, SUCESO_DE_PEDIDO) => {
                    let ahora = monotonico();
                    self.desacople = Some((ahora.saturating_add(PLAZO_DE_SOLTAR_NS), ahora.saturating_add(PERIODO_DE_LATIDO_NS)));
                    self.decir(&mut v, Novedad::PideSoltar(Soltar::Base));
                }
                (DESACOPLE, SUCESO_DE_CANCELADO) => {
                    self.desacople = None;
                    // Puede haberse retirado ya el teclado de la base.
                    self.rebuscar = true;
                    diario.avisar(format!("desacople cancelado, motivo {:?}", m.datos.first()));
                }
                (DESACOPLE, SUCESO_DEL_PESTILLO) => self.cambian(&mut v, |c| matches!(c, Clave::Desacople)),
                (DESACOPLE, SUCESO_DE_CONEXION) => {
                    self.rebuscar = true;
                    self.cambian(&mut v, |c| matches!(c, Clave::Desacople | Clave::Bateria(EL_TECLADO)));
                }
                (BATERIA, _) => self.cambian(&mut v, |c| matches!(c, Clave::Bateria(_) | Clave::Corriente)),
                _ => {}
            }
        }
        v
    }
}

impl Equipo for Surface {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        "Surface Aggregator por puerto serie\n".into()
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Desacople => {
                let r = self.sam.pedir(ESTADO_DEL_PESTILLO, &[], true)?;
                let e = r.first().ok_or_else(|| Fallo::protocolo("estado del pestillo corto"))?;
                Lectura::Interruptor(*e == 1)
            }
            Clave::Bateria(quien) => Lectura::Bateria(self.bateria(quien)?),
            Clave::Corriente => Lectura::Fuente(self.entero(CORRIENTE)? != 0),
            Clave::Perfil => perfiles(&DE_PERFIL, self.entero(LEER_PERFIL)?),
            Clave::Temperatura(i) => {
                let r = self.sam.pedir(destino(TERMICA, EL_SAM, i, 0x01), &[], true)?;
                let d = le16(&r, 0).ok_or_else(|| Fallo::protocolo("temperatura corta"))?;
                // En décimas de kelvin.
                sensor(controlador::familias::plataforma::Magnitud::Temperatura, (i64::from(d) - 2731) * 100)
            }
            Clave::Giro => {
                let r = self.sam.pedir(GIRO, &[], true)?;
                giro(u64::from(le16(&r, 0).ok_or_else(|| Fallo::protocolo("giro corto"))?))
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Desacople, Orden::Soltado(en_uso)) => {
                self.soltado(en_uso)?;
                Ok(Respuesta::Hecho)
            }
            (Clave::Desacople, Orden::Interruptor(si)) => {
                if !*si {
                    self.desacople = None;
                }
                self.sam.pedir(if *si { PEDIR_DESACOPLE } else { CANCELAR_DESACOPLE }, &[], false)?;
                Ok(Respuesta::Hecho)
            }
            (Clave::Perfil, Orden::Perfil(p)) => {
                let codigo = codigo_de(&DE_PERFIL, *p)?;
                self.sam.pedir(FIJAR_PERFIL, &codigo.to_le_bytes(), false)?;
                if self.con_ventilador {
                    self.sam.pedir(PERFIL_DE_VENTILADOR, &[de_ventilador(codigo)], false)?;
                }
                Ok(Respuesta::Hecho)
            }
            _ => Err(no_admite()),
        }
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        // El de la línea de despertar no se confirma aquí: seguiría activa.
        if numero != AVISO {
            return Vec::new();
        }
        if let Err(f) = self.sam.atender() {
            diario.avisar(format!("puerto serie: {}", f));
        }
        let v = self.contar(diario);
        if core::mem::take(&mut self.rebuscar) {
            self.rebuscar(diario);
        }
        v
    }

    fn proximo_plazo(&self) -> i64 {
        // `proxima_prueba` a 0 pide una vuelta ya.
        let prueba = if self.por_probar.is_empty() && self.proxima_prueba != 0 { i64::MAX } else { self.proxima_prueba };
        self.desacople.map_or(prueba, |(plazo, latido)| prueba.min(plazo).min(latido))
    }

    fn vencer(&mut self, diario: &mut Diario) -> Vec<Suceso> {
        let mut v = core::mem::take(&mut self.por_decir);
        self.latir(&mut v, diario);
        if self.proxima_prueba <= monotonico() {
            // Sin pendientes no vuelve a vencer por esto.
            self.proxima_prueba = i64::MAX;
            self.probar_siguiente(diario);
        }
        // Mientras tanto pudieron llegar sucesos.
        v.append(&mut self.contar(diario));
        v
    }

    fn se_repone(&self, clave: Clave) -> bool {
        // Soltar la base es una acción, no un estado.
        !matches!(clave, Clave::Desacople)
    }

    fn hijos(&mut self) -> Vec<Hijo> {
        self.aparatos.iter().map(|a| Hijo { id: a.id(), bus: BUS, nombre: a.nombre() }).collect()
    }

    fn hijo_pedir(&mut self, hijo: u16, pedido: &PedidoHid) -> Result<Vec<u8>, Fallo> {
        let i = self.aparatos.iter().position(|a| a.id() == hijo).ok_or_else(|| Fallo::ausente("el aparato del SAM"))?;
        if *pedido == PedidoHid::Empezar {
            let e = Escucha::de_aparato(&self.aparatos[i]);
            self.atar(e)?;
            self.aparatos[i].escuchado = true;
            return Ok(Vec::new());
        }
        self.aparatos[i].pedir(&mut self.sam, pedido)
    }

    fn hijo_informes(&mut self) -> Vec<(u16, Vec<u8>)> {
        self.repartir();
        core::mem::take(&mut self.informes)
    }

    fn dormir(&mut self, diario: &mut Diario) {
        for e in self.escuchadas.clone() {
            if let Err(f) = self.escuchar(e, false) {
                diario.avisar(format!("sucesos {:#04x}: {}", e.categoria, f));
            }
        }
        self.avisar_energia([PANTALLA_APAGADA, SALIR_DE_D0], diario);
        if let Some(irq) = &self.despertador {
            if let Err(e) = irq.confirmar() {
                diario.avisar(format!("línea de despertar: {:?}", e));
            }
            if let Some(Err(f)) = self.sam.puerto().acpi().map(|a| a.despertar(true)) {
                diario.avisar(format!("línea de despertar: {}", f));
            }
        }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        if self.despertador.is_some()
            && let Some(Err(f)) = self.sam.puerto().acpi().map(|a| a.despertar(false))
        {
            diario.avisar(format!("línea de despertar: {}", f));
        }
        self.sam.puerto().vaciar()?;
        self.avisar_energia([ENTRAR_EN_D0, PANTALLA_ENCENDIDA], diario);
        for e in self.escuchadas.clone() {
            if let Err(f) = self.escuchar(e, true) {
                diario.avisar(format!("sucesos {:#04x}: {}", e.categoria, f));
            }
        }
        Ok(())
    }
}

/// La interrupción por pin que el `_CRS` del SAM declara para despertar.
fn linea_de_despertar(puerto: &dyn PuertoSerie, avisos: &Avisos) -> Result<Interrupcion, Fallo> {
    let acpi = puerto.acpi().ok_or_else(|| Fallo::no_soportado("el puerto no da su aparato del ACPI"))?;
    let n = acpi.recursos()?.iter().position(|r| matches!(r, Recurso::InterrupcionGpio { .. }));
    let n = n.ok_or_else(|| Fallo::ausente("la interrupción por pin del SAM"))?;
    let irq = acpi.interrupcion(n)?;
    avisos.vincular(DESPERTADOR, &irq)?;
    Ok(irq)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let sam = Sam::nuevo(aparato.serie()?);
    let mut s = Surface {
        sam,
        partes: Partes::default(),
        con_ventilador: false,
        escuchadas: Vec::new(),
        aparatos: Vec::new(),
        informes: Vec::new(),
        rebuscar: false,
        con_postura: false,
        funda_puesta: None,
        por_probar: VecDeque::new(),
        // La primera pregunta, en la primera vuelta.
        proxima_prueba: 1,
        despertador: None,
        desacople: None,
        por_decir: Vec::new(),
    };
    s.sam.puerto().avisar_lectura(&avisos, AVISO)?;
    s.sam.puerto().vaciar()?;
    let version = s.entero(VERSION)?;
    diario.anotar(format!("SAM versión {:#010x}", version));
    s.avisar_energia([ENTRAR_EN_D0, PANTALLA_ENCENDIDA], &mut diario);

    // La principal y, en las Book 3, la de la base.
    for (quien, nombre) in [(EL_SAM, "batería"), (EL_TECLADO, "batería de la base")] {
        match s.entero(destino(BATERIA, quien, 1, 0x01)) {
            Ok(v) if v & 0x0f == 0x0f => {
                s.partes.agregar(Clase::Bateria, nombre, Clave::Bateria(quien));
            }
            Ok(_) => {}
            Err(f) => diario.anotar(format!("{}: {}", nombre, f)),
        }
    }
    if s.partes.primera(Clase::Bateria).is_some() {
        s.partes.agregar(Clase::Fuente, "corriente", Clave::Corriente);
    }
    s.con_ventilador = match s.sam.pedir(GIRO, &[], true) {
        Ok(_) => {
            s.partes.agregar(Clase::Sensor, "ventilador", Clave::Giro);
            true
        }
        Err(f) => {
            diario.anotar(format!("ventilador: {}", f));
            false
        }
    };
    match s.entero(LEER_PERFIL) {
        Ok(_) => {
            s.partes.agregar(Clase::Perfil, "perfil de rendimiento", Clave::Perfil);
        }
        Err(f) => diario.anotar(format!("perfil: {}", f)),
    }
    match s.sam.pedir(HAY_SENSORES, &[], true) {
        Ok(r) => {
            let hay = le16(&r, 0).unwrap_or(0);
            for i in (0..16u8).filter(|i| hay & (1 << i) != 0) {
                s.partes.agregar(Clase::Sensor, format!("temperatura {}", i + 1), Clave::Temperatura(i + 1));
            }
        }
        Err(f) => diario.anotar(format!("temperaturas: {}", f)),
    }
    let funda = s.sam.sondear(ESTADO_DE_FUNDA, &[]).ok().and_then(|r| r.first().copied());
    s.funda_puesta = funda.map(|e| e != 0x01);
    s.con_postura = s.sam.sondear(FUENTES_DE_POSTURA, &[]).is_ok() && s.en_tableta().is_ok();
    let mut escuchas = Vec::new();
    if s.con_postura || funda.and_then(como_tableta).is_some() {
        s.partes.agregar(Clase::Teclas, "modo tableta", Clave::Teclas);
    }
    if funda.is_some() {
        escuchas.push(Escucha::del_sam(FUNDA));
    }
    if s.con_postura {
        escuchas.push(Escucha::del_sam(POSTURA));
    }
    if s.sam.sondear(ESTADO_DE_BASE, &[]).is_ok_and(|r| r.len() == 2) {
        s.partes.agregar(Clase::Interruptor, "desacoplar la base", Clave::Desacople);
        escuchas.push(Escucha::del_sam(DESACOPLE));
    }
    if s.partes.primera(Clase::Bateria).is_some() {
        escuchas.push(Escucha::del_sam(BATERIA));
    }
    if (0..s.partes.cuantas()).any(|i| matches!(s.partes.clave(i), Some(Clave::Bateria(EL_TECLADO)))) {
        escuchas.push(Escucha { registro: Registro::Kip, categoria: BATERIA, instancia: 0, banderas: 1 });
    }
    for e in escuchas {
        if let Err(f) = s.atar(e) {
            diario.avisar(format!("sin avisos de {:#04x}: {}", e.categoria, f));
        }
    }
    match linea_de_despertar(s.sam.puerto(), &avisos) {
        Ok(irq) => s.despertador = Some(irq),
        Err(f) => diario.anotar(format!("sin línea de despertar: {}", f)),
    }
    for quien in [EL_SAM, EL_TECLADO] {
        s.por_probar.extend(INSTANCIAS.map(|i| (quien, i, false)));
    }
    s.por_probar.push_back((EL_SAM, SENSORES, false));
    // Sin ninguna otra parte no hay de qué arrancar: se pregunta ya.
    while s.partes.vacia() && !s.por_probar.is_empty() && s.aparatos.is_empty() {
        s.probar_siguiente(&mut diario);
    }
    marcas::controlador(s, diario)
}
