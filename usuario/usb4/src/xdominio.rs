//! Otro equipo al final del cable: quién es, unir los carriles entre los dos y
//! qué servicios ofrece cada uno.
//!
//! Los dos lados hacen lo mismo a la vez y se preguntan uno al otro, así que
//! nada de esto espera: se manda un pedido, se apunta cuándo vence y se sigue
//! atendiendo. Quien une los carriles es el del identificador menor; el otro los
//! prepara cuando se lo pide.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::{Causa, Fallo};

use crate::control::{Paquete, cabecera, clase};
use crate::dominio::{Dominio, Novedad};
use crate::propiedades::{Directorio, Valor};
use crate::red::Red;
use crate::registros::{carril, sacar};
use crate::topologia::{Ad, ancho};

/// Protocolo de descubrimiento: b638d70e-42ff-40bb-97c2-90e2c0b2ff07.
const PROTOCOLO: [u32; 4] = palabras_de([
    0xb6, 0x38, 0xd7, 0x0e, 0x42, 0xff, 0x40, 0xbb, 0x97, 0xc2, 0x90, 0xe2, 0xc0, 0xb2, 0xff, 0x07,
]);

mod que {
    pub const UUID_VIEJO: u32 = 1;
    pub const UUID_DA: u32 = 2;
    pub const PROPIEDADES: u32 = 3;
    pub const PROPIEDADES_DA: u32 = 4;
    pub const CAMBIARON: u32 = 5;
    pub const CAMBIARON_DA: u32 = 6;
    pub const ERROR: u32 = 7;
    pub const UUID: u32 = 12;
    pub const ENLACE: u32 = 15;
    pub const ENLACE_DA: u32 = 16;
    pub const CAMBIAR_ENLACE: u32 = 17;
    pub const CAMBIAR_ENLACE_DA: u32 = 18;
}

mod error {
    pub const PAQUETE: u32 = 1;
    pub const DOMINIO: u32 = 2;
    pub const NO_SOPORTADO: u32 = 3;
    pub const NO_LISTO: u32 = 4;
}

/// Palabras del encabezado: ruta, largo con secuencia, protocolo y tipo.
const ENCABEZADO: usize = 8;
/// Las propiedades van después de los dos identificadores, el lugar y la versión.
const PROPIEDADES_EN: usize = ENCABEZADO + 10;
/// Palabras de propiedades que caben en una respuesta.
const PROPIEDADES_POR_PAQUETE: usize = (256 - 4 - 4 * PROPIEDADES_EN) / 4;
const PROPIEDADES_MAXIMAS: usize = 500;

const PRONTO_MS: u64 = 100;
const PLAZO_MS: u64 = 1000;
const UNION_MS: u64 = 10_000;
const INTENTOS: u8 = 10;
/// Salto más alto de un equipo que no lo dice.
const SALTO_MAXIMO: u16 = 15;

/// Un identificador como texto (b638d70e-42ff-…) da los bytes en ese orden, y
/// viajan de a cuatro con el primero en el byte bajo.
pub(crate) const fn palabras_de(b: [u8; 16]) -> [u32; 4] {
    let mut p = [0; 4];
    let mut n = 0;
    while n < 4 {
        p[n] = u32::from_le_bytes([b[4 * n], b[4 * n + 1], b[4 * n + 2], b[4 * n + 3]]);
        n += 1;
    }
    p
}

pub(crate) fn uuid_de(p: &Paquete, desde: usize) -> [u8; 16] {
    let mut b = [0; 16];
    for (n, d) in b.chunks_exact_mut(4).enumerate() {
        d.copy_from_slice(&p.palabra(desde + n).to_le_bytes());
    }
    b
}

pub(crate) fn en_ms(ms: u64) -> i64 {
    monotonico().saturating_add((ms as i64).saturating_mul(1_000_000))
}

/// Con qué se presenta este equipo.
#[derive(Clone, Debug)]
pub struct Propias {
    nombre: String,
    /// Sube cada vez que cambian, para que el otro las vuelva a pedir.
    version: u32,
}

impl Propias {
    pub fn nuevas(nombre: &str) -> Propias {
        Propias { nombre: nombre.to_string(), version: 1 }
    }
}

/// Por dónde va el trato con el otro equipo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paso {
    Inicio,
    Identificar,
    MirarEnlace,
    PedirUnion,
    MirarUnion,
    /// Este lado inicia la unión.
    Unir,
    /// El otro la inicia: se espera su pedido.
    EsperarPedido,
    /// Los carriles se están uniendo.
    EsperarUnion { hasta: i64 },
    Propiedades,
    Listo,
    Fallido,
}

pub struct Equipo {
    pub puerto: Ad,
    pub ruta: u64,
    pub propio: [u8; 16],
    pub uuid: Option<[u8; 16]>,
    pub marca: String,
    pub nombre: String,
    pub fabricante: u32,
    pub dispositivo: u32,
    pub salto_maximo: u16,
    pub velocidad: u8,
    pub ancho: u8,
    pub paso: Paso,
    pub ido: bool,
    /// Enlace y profundidad que le puso el administrador de firmware.
    pub(crate) por_firmware: Option<(u8, u8)>,
    pub(crate) anunciado: bool,
    pub(crate) red: Option<Red>,
    intentos: u8,
    /// Cuándo toca el paso.
    cuando: Option<i64>,
    /// Qué respuesta se espera y hasta cuándo.
    espera: Option<(u32, i64)>,
    /// Intentos que quedan de avisarle que hay propiedades, y cuándo.
    avisarle: Option<(u8, i64)>,
    puede_unir: bool,
    ancho_pedido: u32,
    bloque: Vec<u32>,
    version: Option<u32>,
    pub(crate) propiedades: Directorio,
}

impl Equipo {
    fn ir_a(&mut self, paso: Paso, ms: u64) {
        self.paso = paso;
        self.intentos = INTENTOS;
        self.cuando = Some(en_ms(ms));
        self.bloque.clear();
    }

    pub fn titulo(&self) -> String {
        match (self.nombre.is_empty(), self.marca.is_empty()) {
            (true, true) => format!("otro equipo en {:x}", self.ruta),
            (true, false) => self.marca.clone(),
            _ => self.nombre.clone(),
        }
    }

    fn proximo(&self) -> Option<i64> {
        let mio = match self.espera {
            Some((_, vence)) => Some(vence),
            None => [self.cuando, self.avisarle.map(|(_, c)| c)].into_iter().flatten().min(),
        };
        [mio, self.red.as_ref().and_then(|r| r.proximo())].into_iter().flatten().min()
    }
}

impl Dominio {
    // --- Altas y bajas ---

    /// En un puerto con enlace no contesta un enrutador: hay otro equipo.
    pub(crate) fn mirar_equipo(&mut self, a: Ad, ruta: u64) {
        if !self.permitidos.equipos || self.topo.ad(a).equipo.is_some() {
            return;
        }
        let Some(propio) = self.topo.raiz.and_then(|r| self.topo.ver(r)).map(|x| x.uuid) else { return };
        // Hasta abrirlo, por el puerto solo pasa la configuración de aparatos.
        let r = self.abrir_puerto(a);
        self.seguir("al abrir el puerto de otro equipo", r);
        let r = self.puerto_entre_equipos(a, true);
        self.seguir("al marcar el puerto de otro equipo", r);
        let q = self.agregar_equipo(a, ruta, propio, None, None);
        self.preparar_union(q, a);
        self.anotar(format!("hay otro equipo en {:x}", ruta));
    }

    fn preparar_union(&mut self, q: u32, a: Ad) {
        let Some(pareja) = self.topo.pareja(a) else { return };
        if self.generacion_enlace(a).is_ok_and(|g| g >= 4) {
            // Desde USB4 v2 los carriles ya vienen unidos.
            self.topo.cambiar(a, |x| x.unido = true);
            self.topo.cambiar(pareja, |x| x.unido = true);
        } else if let Some(x) = self.equipos.get_mut(&q) {
            x.puede_unir = true;
        }
    }

    pub(crate) fn agregar_equipo(
        &mut self,
        puerto: Ad,
        ruta: u64,
        propio: [u8; 16],
        uuid: Option<[u8; 16]>,
        por_firmware: Option<(u8, u8)>,
    ) -> u32 {
        let id = self.siguiente_equipo;
        self.siguiente_equipo = id.wrapping_add(1);
        self.equipos.insert(
            id,
            Equipo {
                puerto,
                ruta,
                propio,
                uuid,
                marca: String::new(),
                nombre: String::new(),
                fabricante: 0,
                dispositivo: 0,
                salto_maximo: SALTO_MAXIMO,
                velocidad: 0,
                ancho: 0,
                paso: Paso::Inicio,
                ido: false,
                por_firmware,
                anunciado: false,
                red: None,
                intentos: INTENTOS,
                cuando: Some(en_ms(PRONTO_MS)),
                espera: None,
                avisarle: None,
                puede_unir: false,
                ancho_pedido: 0,
                bloque: Vec::new(),
                version: None,
                propiedades: Directorio::default(),
            },
        );
        self.topo.cambiar(puerto, |x| x.equipo = Some(id));
        id
    }

    pub(crate) fn equipo_se_fue(&mut self, q: u32) {
        if let Some(x) = self.equipos.get_mut(&q) {
            x.ido = true;
        }
        self.quitar_equipo(q);
    }

    /// Olvida a otro equipo y deja su puerto como estaba.
    pub(crate) fn quitar_equipo(&mut self, q: u32) {
        self.red_quitar(q);
        let Some(x) = self.equipos.remove(&q) else { return };
        let a = x.puerto;
        self.topo.cambiar(a, |p| p.equipo = None);
        if x.por_firmware.is_none() && !self.topo.ido(a.e) {
            if let Err(f) = self.puerto_entre_equipos(a, false) {
                self.anotar(format!("al soltar el puerto de otro equipo: {}", f));
            }
            if let Some(pareja) = self.topo.pareja(a) {
                if self.generacion_enlace(a).is_ok_and(|g| g >= 4) {
                    self.topo.cambiar(a, |p| p.unido = false);
                    self.topo.cambiar(pareja, |p| p.unido = false);
                } else if self.topo.ad(a).unido {
                    self.separar_carriles(a);
                    if let Err(f) = self.releer_creditos(a) {
                        self.anotar(format!("al leer los búferes del puerto {}: {}", a.p, f));
                    }
                } else if let Err(f) = self.encender_carril(pareja, true) {
                    self.anotar(format!("al encender el segundo carril del puerto {}: {}", a.p, f));
                }
            }
        }
        self.anotar(format!("se desconectó {}", x.titulo()));
        if let (true, Some(uuid)) = (x.anunciado, x.uuid) {
            self.novedades.push_back(Novedad::EquipoDesconectado { uuid });
        }
    }

    /// Vuelve a tratar con los demás equipos: mientras este dormía pudieron
    /// cambiar.
    pub(crate) fn reanudar_equipos(&mut self) {
        for q in self.equipos.keys().copied().collect::<Vec<_>>() {
            if self.equipos.get(&q).is_some_and(|x| x.ido) {
                self.quitar_equipo(q);
            } else if let Some(x) = self.equipos.get_mut(&q) {
                x.espera = None;
                x.avisarle = None;
                x.ir_a(Paso::Inicio, PRONTO_MS);
            }
        }
    }

    /// Cambia el nombre con el que se presenta este equipo.
    pub fn renombrar(&mut self, nombre: &str) {
        self.propiedades.nombre = nombre.to_string();
        self.propiedades.version = self.propiedades.version.wrapping_add(1);
        for x in self.equipos.values_mut() {
            x.avisarle = Some((INTENTOS, en_ms(PRONTO_MS)));
        }
    }

    // --- Seguir el trato ---

    pub(crate) fn proximo_equipos(&self) -> Option<i64> {
        self.equipos.values().filter_map(Equipo::proximo).min()
    }

    pub(crate) fn avanzar_equipos(&mut self) {
        for q in self.equipos.keys().copied().collect::<Vec<_>>() {
            self.avanzar_equipo(q);
            self.red_avanzar(q);
        }
    }

    fn avanzar_equipo(&mut self, q: u32) {
        let ahora = monotonico();
        let Some(x) = self.equipos.get_mut(&q) else { return };
        if x.ido {
            x.cuando = None;
            x.avisarle = None;
            x.espera = None;
            return;
        }
        if let Some((tipo, vence)) = x.espera {
            if vence > ahora {
                return;
            }
            x.espera = None;
            if tipo == que::CAMBIARON_DA {
                x.avisarle = x.avisarle.and_then(|(n, _)| Some((n.checked_sub(1)?, en_ms(PLAZO_MS))));
            } else {
                self.reintentar(q, &Fallo::plazo("la respuesta del otro equipo"));
            }
            return;
        }
        if x.cuando.is_some_and(|c| c <= ahora) {
            x.cuando = None;
            self.paso_equipo(q);
        } else if let Some((n, _)) = x.avisarle.filter(|(_, c)| *c <= ahora) {
            let propio = palabras_de(x.propio);
            self.pedir_equipo(q, n, que::CAMBIARON, que::CAMBIARON_DA, &propio);
        }
    }

    /// El paso falló: otra vez, hasta que se acaben los intentos.
    fn reintentar(&mut self, q: u32, f: &Fallo) {
        let Some(x) = self.equipos.get_mut(&q) else { return };
        if f.causa != Causa::NoSoportado && x.intentos > 0 {
            x.intentos -= 1;
            x.cuando = Some(en_ms(PLAZO_MS));
            return;
        }
        let (paso, titulo) = (x.paso, x.titulo());
        match paso {
            // Sin unir los carriles también se habla, a la mitad de velocidad.
            Paso::MirarEnlace | Paso::PedirUnion | Paso::MirarUnion | Paso::Unir | Paso::EsperarPedido | Paso::EsperarUnion { .. } => {
                x.ir_a(Paso::Propiedades, PLAZO_MS);
                self.anotar(format!("{}: el enlace queda con un carril: {}", titulo, f));
            }
            _ => {
                x.paso = Paso::Fallido;
                x.cuando = None;
                x.avisarle = None;
                self.avisar(format!("no hubo trato con {} ({:?}): {}", titulo, paso, f));
            }
        }
    }

    fn paso_equipo(&mut self, q: u32) {
        let Some(x) = self.equipos.get_mut(&q) else { return };
        let (a, intentos) = (x.puerto, x.intentos);
        match x.paso {
            Paso::Inicio if x.por_firmware.is_some() => {
                x.avisarle = Some((INTENTOS, en_ms(PRONTO_MS)));
                x.ir_a(Paso::Propiedades, PLAZO_MS);
            }
            Paso::Inicio => x.ir_a(Paso::Identificar, PRONTO_MS),
            Paso::Identificar => self.pedir_equipo(q, intentos, que::UUID, que::UUID_DA, &[]),
            Paso::MirarEnlace | Paso::MirarUnion => self.pedir_equipo(q, intentos, que::ENLACE, que::ENLACE_DA, &[]),
            Paso::PedirUnion => {
                let r = self.de_carril(a, carril::CS_1).and_then(|r| self.ad1(a, r));
                match r {
                    Ok(v) => {
                        let velocidad = v & carril::CS_1_VELOCIDAD;
                        let pedido = carril::CS_1_ANCHO_DOS >> carril::CS_1_ANCHO.trailing_zeros() | velocidad << 8;
                        self.pedir_equipo(q, intentos, que::CAMBIAR_ENLACE, que::CAMBIAR_ENLACE_DA, &[pedido]);
                    }
                    Err(f) => self.reintentar(q, &f),
                }
            }
            Paso::Unir => match self.iniciar_union(a) {
                Ok(()) => self.esperar_union(q),
                Err(f) => {
                    x_sin_intentos(self, q);
                    self.reintentar(q, &f);
                }
            },
            Paso::EsperarPedido => {
                let pedido = x.ancho_pedido;
                if pedido == 0 {
                    return self.reintentar(q, &Fallo::plazo("que el otro equipo pida unir los carriles"));
                }
                let dos = pedido == carril::CS_1_ANCHO_DOS >> carril::CS_1_ANCHO.trailing_zeros();
                let cual = if dos { ancho::DOS } else { ancho::UNO };
                let r = match self.topo.pareja(a) {
                    Some(p) => self.pedir_ancho(p, cual).and_then(|()| self.pedir_ancho(a, cual)),
                    None => Err(Fallo::no_soportado("unir los carriles de un puerto que tiene uno")),
                };
                match r {
                    Ok(()) if dos => self.esperar_union(q),
                    Ok(()) => {
                        if let Some(x) = self.equipos.get_mut(&q) {
                            x.ir_a(Paso::Propiedades, PLAZO_MS);
                        }
                    }
                    Err(f) => {
                        x_sin_intentos(self, q);
                        self.reintentar(q, &f);
                    }
                }
            }
            Paso::EsperarUnion { hasta } => self.mirar_union(q, a, hasta),
            Paso::Propiedades => self.pedir_propiedades(q),
            Paso::Listo => {
                x.ir_a(Paso::Propiedades, 0);
            }
            Paso::Fallido => {}
        }
    }

    fn iniciar_union(&mut self, a: Ad) -> Result<(), Fallo> {
        let pareja = self.topo.pareja(a).ok_or_else(|| Fallo::no_soportado("unir los carriles de un puerto que tiene uno"))?;
        self.encender_carril(pareja, true)?;
        if !self.esperar_enlace(pareja, true)? {
            return Err(Fallo::ausente("el segundo carril del cable"));
        }
        self.unir_carriles(a)
    }

    fn esperar_union(&mut self, q: u32) {
        if let Some(x) = self.equipos.get_mut(&q) {
            x.paso = Paso::EsperarUnion { hasta: en_ms(UNION_MS) };
            x.cuando = Some(en_ms(20));
        }
    }

    fn mirar_union(&mut self, q: u32, a: Ad, hasta: i64) {
        match self.ancho(a) {
            Ok(v) if v & (ancho::DOS | ancho::ASIMETRICO_TX | ancho::ASIMETRICO_RX) != 0 => {
                for p in [Some(a), self.topo.pareja(a)].into_iter().flatten() {
                    self.topo.cambiar(p, |p| p.unido = true);
                }
                let r = self.releer_creditos(a);
                self.seguir("al leer los búferes del puerto de otro equipo", r);
                if let Some(x) = self.equipos.get_mut(&q) {
                    x.ir_a(Paso::Propiedades, PLAZO_MS);
                }
            }
            // El puerto se cierra un momento mientras cambia.
            Err(f) if f.causa != Causa::Rechazado => {
                x_sin_intentos(self, q);
                self.reintentar(q, &f);
            }
            _ if monotonico() < hasta => {
                if let Some(x) = self.equipos.get_mut(&q) {
                    x.cuando = Some(en_ms(20));
                }
            }
            _ => {
                x_sin_intentos(self, q);
                self.reintentar(q, &Fallo::plazo("que se unieran los carriles"));
            }
        }
    }

    // --- Pedidos ---

    fn pedir_equipo(&mut self, q: u32, intento: u8, tipo: u32, respuesta: u32, cuerpo: &[u32]) {
        let Some(x) = self.equipos.get_mut(&q) else { return };
        x.espera = Some((respuesta, en_ms(PLAZO_MS)));
        let ruta = x.ruta;
        // Si no sale, vence y se repite.
        if let Err(f) = self.mandar_equipo(clase::EQUIPO_PEDIDO, ruta, u32::from(intento), tipo, cuerpo) {
            self.anotar(format!("un pedido a otro equipo no salió: {}", f));
        }
    }

    fn mandar_equipo(&mut self, clase: u8, ruta: u64, secuencia: u32, tipo: u32, cuerpo: &[u32]) -> Result<(), Fallo> {
        let p = armar(ruta, secuencia, &PROTOCOLO, tipo, cuerpo);
        self.control.enviar(clase, &p)
    }

    fn pedir_propiedades(&mut self, q: u32) {
        let Some(x) = self.equipos.get(&q) else { return };
        let Some(uuid) = x.uuid else {
            return self.reintentar(q, &Fallo::protocolo("no se sabe quién es"));
        };
        let mut cuerpo = Vec::from(palabras_de(x.propio));
        cuerpo.extend_from_slice(&palabras_de(uuid));
        cuerpo.push(x.bloque.len() as u32 & 0xFFFF);
        let intento = x.intentos;
        self.pedir_equipo(q, intento, que::PROPIEDADES, que::PROPIEDADES_DA, &cuerpo);
    }

    // --- Lo que llega ---

    pub(crate) fn paquete_de_equipo(&mut self, p: Paquete) {
        // El largo cuenta desde después de sí mismo.
        let n = p.palabras.len();
        if n < ENCABEZADO || p.palabra(2) as usize & 0x3F != n - 3 {
            return self.anotar(format!("un paquete de otro equipo mide {} palabras y no dice eso", n));
        }
        let ruta = p.ruta();
        let q = self.equipos.iter().find(|(_, x)| x.ruta == ruta && !x.ido).map(|(q, _)| *q);
        let protocolo = [p.palabra(3), p.palabra(4), p.palabra(5), p.palabra(6)];
        if protocolo == PROTOCOLO {
            if p.clase == clase::EQUIPO_PEDIDO {
                self.contestar(q, ruta, &p);
            } else if let Some(q) = q {
                self.respuesta(q, &p);
            }
        } else if let Some(q) = q {
            self.red_paquete(q, &p, &protocolo);
        }
    }

    fn contestar(&mut self, q: Option<u32>, ruta: u64, p: &Paquete) {
        let secuencia = p.palabra(2) >> 27 & 3;
        let r = match self.preparar_respuesta(q, p) {
            Ok((tipo, cuerpo)) => self.mandar_equipo(clase::EQUIPO_RESPUESTA, ruta, secuencia, tipo, &cuerpo),
            Err(codigo) => self.mandar_equipo(clase::EQUIPO_RESPUESTA, ruta, secuencia, que::ERROR, &[codigo]),
        };
        if let Err(f) = r {
            self.anotar(format!("no salió una respuesta a otro equipo: {}", f));
        }
    }

    fn preparar_respuesta(&mut self, q: Option<u32>, p: &Paquete) -> Result<(u32, Vec<u32>), u32> {
        let propio = self.topo.raiz.and_then(|r| self.topo.ver(r)).map(|x| x.uuid).ok_or(error::NO_LISTO)?;
        let tipo = p.palabra(7);
        match tipo {
            que::UUID | que::UUID_VIEJO => {
                // Se despertó después que este: se empieza otra vez.
                if let Some(x) = q.and_then(|q| self.equipos.get_mut(&q)).filter(|x| x.paso == Paso::Fallido) {
                    x.ir_a(Paso::Inicio, PRONTO_MS);
                }
                let mut c = Vec::from(palabras_de(propio));
                c.extend_from_slice(&cabecera(p.ruta()));
                Ok((que::UUID_DA, c))
            }
            que::PROPIEDADES => self.dar_propiedades(q.ok_or(error::NO_LISTO)?, p),
            que::CAMBIARON => {
                if let Some(x) = q.and_then(|q| self.equipos.get_mut(&q)).filter(|x| x.paso == Paso::Listo) {
                    x.cuando = Some(en_ms(PRONTO_MS));
                }
                Ok((que::CAMBIARON_DA, Vec::new()))
            }
            que::ENLACE => {
                let a = q.and_then(|q| self.equipos.get(&q)).ok_or(error::NO_LISTO)?.puerto;
                let mut v = [0; 2];
                let leido = self.de_carril(a, carril::CS_0).and_then(|r| self.leer_ad(a, r, &mut v));
                if let Err(f) = leido {
                    self.anotar(format!("no se pudo leer el enlace que pregunta otro equipo: {}", f));
                    return Err(error::NO_LISTO);
                }
                let estado = sacar(v[0], carril::CS_0_ANCHO)
                    | sacar(v[1], carril::CS_1_ANCHO) << 8
                    | sacar(v[0], carril::CS_0_VELOCIDAD) << 16
                    | sacar(v[1], carril::CS_1_VELOCIDAD) << 24;
                Ok((que::ENLACE_DA, alloc::vec![0, estado]))
            }
            que::CAMBIAR_ENLACE => {
                let x = q.and_then(|q| self.equipos.get_mut(&q)).ok_or(error::NO_LISTO)?;
                if x.paso != Paso::EsperarPedido || p.palabras.len() <= ENCABEZADO {
                    return Err(error::NO_LISTO);
                }
                x.ancho_pedido = p.palabra(ENCABEZADO) & 0xFF;
                x.cuando = Some(en_ms(PRONTO_MS));
                Ok((que::CAMBIAR_ENLACE_DA, alloc::vec![0]))
            }
            _ => Err(error::NO_SOPORTADO),
        }
    }

    fn dar_propiedades(&mut self, q: u32, p: &Paquete) -> Result<(u32, Vec<u32>), u32> {
        let x = self.equipos.get(&q).ok_or(error::NO_LISTO)?;
        if uuid_de(p, ENCABEZADO + 4) != x.propio {
            return Err(error::DOMINIO);
        }
        let desde = p.palabra(ENCABEZADO + 8) as usize & 0xFFFF;
        let bloque = self.bloque_propio(x.puerto);
        let resto = bloque.get(desde..).filter(|r| !r.is_empty()).ok_or(error::PAQUETE)?;
        let mut c = Vec::from(palabras_de(x.propio));
        c.extend_from_slice(&palabras_de(uuid_de(p, ENCABEZADO)));
        c.push(desde as u32 | (bloque.len() as u32) << 16);
        c.push(self.propiedades.version);
        c.extend_from_slice(&resto[..resto.len().min(PROPIEDADES_POR_PAQUETE)]);
        Ok((que::PROPIEDADES_DA, c))
    }

    fn bloque_propio(&self, puerto: Ad) -> Vec<u32> {
        let mut d = Directorio::default();
        // El fabricante y el modelo son los del chip: el sistema no tiene uno.
        d.poner("vendorid", Valor::Numero(u32::from(self.info.fabricante)));
        d.poner("vendorid", Valor::Texto(String::from("Nuvarok")));
        d.poner("deviceid", Valor::Numero(u32::from(self.info.dispositivo)));
        d.poner("deviceid", Valor::Texto(self.propiedades.nombre.chars().take(63).collect()));
        d.poner("devicerv", Valor::Numero(1));
        d.poner("maxhopid", Valor::Numero(u32::from(self.topo.ad(puerto).salto_entrada)));
        if self.opciones.red {
            d.poner("network", Valor::Directorio(crate::red::directorio()));
        }
        d.escribir()
    }

    fn respuesta(&mut self, q: u32, p: &Paquete) {
        let Some(x) = self.equipos.get_mut(&q) else { return };
        let Some((esperada, _)) = x.espera else { return };
        let tipo = p.palabra(7);
        if tipo == que::ERROR {
            x.espera = None;
            let f = match p.palabra(ENCABEZADO) {
                error::NO_SOPORTADO => Fallo::no_soportado("eso en el otro equipo"),
                error::NO_LISTO => Fallo::nuevo(Causa::Rechazado, "el otro equipo todavía no está listo"),
                n => Fallo::protocolo(format!("el otro equipo contestó el error {}", n)),
            };
            if esperada == que::CAMBIARON_DA {
                x.avisarle = x.avisarle.and_then(|(n, _)| Some((n.checked_sub(1)?, en_ms(PLAZO_MS))));
            } else {
                self.reintentar(q, &f);
            }
            return;
        }
        if tipo != esperada {
            return;
        }
        x.espera = None;
        match tipo {
            que::CAMBIARON_DA => x.avisarle = None,
            que::UUID_DA => self.identificado(q, uuid_de(p, ENCABEZADO), p.palabras.len()),
            que::ENLACE_DA => {
                let estado = p.palabra(ENCABEZADO + 1);
                if p.palabra(ENCABEZADO) != 0 {
                    return self.reintentar(q, &Fallo::protocolo("el otro equipo no pudo leer su enlace"));
                }
                // Ancho que admite: el bit 1 es el de dos carriles.
                if estado & 0xFF < 2 {
                    return self.reintentar(q, &Fallo::no_soportado("unir carriles en el otro equipo"));
                }
                if x.paso == Paso::MirarUnion {
                    x.ir_a(Paso::Unir, PLAZO_MS);
                } else if x.uuid.is_some_and(|u| x.propio > u) {
                    x.ancho_pedido = 0;
                    x.ir_a(Paso::EsperarPedido, PLAZO_MS);
                } else {
                    x.ir_a(Paso::PedirUnion, PLAZO_MS);
                }
            }
            que::CAMBIAR_ENLACE_DA => {
                if p.palabra(ENCABEZADO) == 0 {
                    x.ir_a(Paso::MirarUnion, PLAZO_MS);
                } else {
                    self.reintentar(q, &Fallo::protocolo("el otro equipo no quiso unir los carriles"));
                }
            }
            que::PROPIEDADES_DA => {
                if let Err(f) = self.propiedades_llegaron(q, p) {
                    if let Some(x) = self.equipos.get_mut(&q) {
                        x.bloque.clear();
                    }
                    self.reintentar(q, &f);
                }
            }
            _ => {}
        }
    }

    fn identificado(&mut self, q: u32, uuid: [u8; 16], largo: usize) {
        let Some(x) = self.equipos.get_mut(&q) else { return };
        if largo < ENCABEZADO + 4 {
            return self.reintentar(q, &Fallo::protocolo("el otro equipo no dijo su identificador"));
        }
        if x.uuid.is_some_and(|u| u != uuid) {
            // Cambiaron el cable mientras dormía.
            let puerto = x.puerto;
            self.equipo_se_fue(q);
            return self.mirar_puerto(puerto);
        }
        x.uuid = Some(uuid);
        if uuid == x.propio {
            // Un cable de un puerto a otro del mismo equipo: no se une solo.
            x.puede_unir = false;
        }
        x.avisarle = Some((INTENTOS, en_ms(PRONTO_MS)));
        let (paso, puerto) = (if x.puede_unir { Paso::MirarEnlace } else { Paso::Propiedades }, x.puerto);
        x.ir_a(paso, PLAZO_MS);
        if paso == Paso::MirarEnlace && self.topo.ad(puerto).unido {
            // Siguen unidos de antes de dormir.
            if let Some(x) = self.equipos.get_mut(&q) {
                x.ir_a(Paso::Propiedades, PLAZO_MS);
            }
        }
    }

    fn propiedades_llegaron(&mut self, q: u32, p: &Paquete) -> Result<(), Fallo> {
        let Some(x) = self.equipos.get_mut(&q) else { return Ok(()) };
        let (lugar, version) = (p.palabra(ENCABEZADO + 8), p.palabra(ENCABEZADO + 9));
        let (desde, total) = (lugar as usize & 0xFFFF, (lugar >> 16) as usize);
        let datos = p.palabras.get(PROPIEDADES_EN..).unwrap_or(&[]);
        if desde != x.bloque.len() || datos.is_empty() || total > PROPIEDADES_MAXIMAS || desde + datos.len() > total {
            return Err(Fallo::protocolo(format!("propiedades que no encajan: {} palabras en {} de {}", datos.len(), desde, total)));
        }
        x.bloque.extend_from_slice(datos);
        if x.bloque.len() < total {
            x.cuando = Some(monotonico());
            return Ok(());
        }
        let d = Directorio::leer(&x.bloque)?;
        let falta = |que: &str| Fallo::protocolo(format!("el otro equipo no dice su {}", que));
        x.dispositivo = d.numero("deviceid").ok_or_else(|| falta("deviceid"))?;
        x.fabricante = d.numero("vendorid").ok_or_else(|| falta("vendorid"))?;
        x.salto_maximo = d.numero("maxhopid").map_or(SALTO_MAXIMO, |n| n.min(0x7FF) as u16);
        x.nombre = d.texto("deviceid").unwrap_or("").to_string();
        x.marca = d.texto("vendorid").unwrap_or("").to_string();
        x.version = Some(version);
        x.propiedades = d;
        x.paso = Paso::Listo;
        x.cuando = None;
        x.bloque.clear();
        let (a, nuevo) = (x.puerto, !core::mem::replace(&mut x.anunciado, true));
        let (uuid, nombre, puede_unir) = (x.uuid, x.titulo(), x.puede_unir);
        if nuevo && puede_unir && !self.topo.ad(a).unido {
            // El carril que no se usa solo gasta.
            if let Some(pareja) = self.topo.pareja(a) {
                let r = self.encender_carril(pareja, false);
                self.seguir("al apagar el carril que no se usa", r);
            }
        }
        // Con el administrador de firmware estos registros no siempre se dejan leer.
        let (velocidad, cuantos) = (self.velocidad(a).unwrap_or(0), self.ancho(a).unwrap_or(0));
        if let Some(x) = self.equipos.get_mut(&q) {
            (x.velocidad, x.ancho) = (velocidad, cuantos);
        }
        if let (true, Some(uuid)) = (nuevo, uuid) {
            self.anotar(format!("el otro equipo es {}", nombre));
            self.novedades.push_back(Novedad::EquipoConectado { uuid, nombre });
        }
        self.red_revisar(q);
        Ok(())
    }
}

/// Lo que falló no se arregla repitiéndolo.
fn x_sin_intentos(d: &mut Dominio, q: u32) {
    if let Some(x) = d.equipos.get_mut(&q) {
        x.intentos = 0;
    }
}

/// Un paquete entre equipos con su encabezado.
pub(crate) fn armar(ruta: u64, secuencia: u32, protocolo: &[u32; 4], tipo_o_uuid: u32, cuerpo: &[u32]) -> Vec<u32> {
    let mut p = Vec::from(cabecera(ruta));
    p.push((5 + cuerpo.len()) as u32 & 0x3F | (secuencia & 3) << 27);
    p.extend_from_slice(protocolo);
    p.push(tipo_o_uuid);
    p.extend_from_slice(cuerpo);
    p
}
