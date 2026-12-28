//! La convivencia que sigue al Bluetooth: se atiende lo que este cuenta de sí
//! (mensajes del firmware, tablón de avisos y contadores del árbitro), se mira
//! lo que hace el wifi y se elige el caso de reparto de antena (tabla PTA) y el
//! ritmo TDMA que corresponden. La banda y el camino de la antena los pone
//! `coex`. No se sigue: el ritmo especial para mandos de juego, el modo sin
//! reparto de las placas con dos antenas ni el alargue de turno del wifi cuando
//! el acuse cae a CCK.

use controlador::fallo::Fallo;

use crate::chip::Chip;
use crate::coex_datos::{self, Casos};
use crate::efuse::Efuse;
use crate::equipo::Equipo;
use crate::ordenes;

const RITMO_TDMA: u8 = 0x60;
const PEDIR_INFO: u8 = 0x61;
const NO_IGNORAR_WIFI: u8 = 0x63;
const CANAL_DEL_WIFI: u8 = 0x66;
const CONTROL: u8 = 0x69;
const CONTROL_RANURAS: u8 = 0x0b;
const CONTROL_TURNO_A: u8 = 0x0d;
const CONTROL_TURNO_B: u8 = 0x07;

/// El tablón de avisos que comparten wifi y Bluetooth.
const TABLON: u32 = 0x00aa;
const AVISAR_BT: u16 = 1 << 15;
const ACTIVO: u16 = 1 << 0;
const ENCENDIDO: u16 = 1 << 1;
const OCUPADO_EN_LO_SUYO: u16 = 1 << 2;
const CON_TDMA: u16 = 1 << 9;
const FIJAR_2M: u16 = 1 << 10;

/// Lo que dice el Bluetooth en su segundo byte.
const CON_ENLACE: u8 = 1 << 0;
const VOZ: u8 = 1 << 1;
const BUSCANDO: u8 = 1 << 2;
const ENTRADA: u8 = 1 << 5;
const AUDIO: u8 = 1 << 6;
const RED: u8 = 1 << 7;

/// Quién escribió el mensaje sobre el Bluetooth.
const DEL_FIRMWARE: u8 = 0;
const RESPUESTA: u8 = 1;
const ESPONTANEO: u8 = 2;
const DEL_TABLON: u8 = 4;

/// Turnos de la tabla de la segunda mitad de un ritmo alterno.
const TURNO_ALTERNO: u32 = 0x5a5a_5aaa;

/// Vueltas (segundos) que se mantiene cada estado pasajero.
const RESTO_OCUPADO: u8 = 12;
const RESTO_BUSQUEDA: u8 = 4;
const RESTO_MULTIENLACE: u8 = 3;
const RECIEN_ENCENDIDO: u8 = 15;
/// Tramas por segundo a partir de las que el wifi está ocupado.
const TRAMAS_DE_OCUPADO: u32 = 50;

/// Canales de 5 GHz cuyos armónicos tapan al Bluetooth en el 8822B: (canal del
/// wifi, canal a saltar, ancho a saltar).
const SALTOS_5G: [(u8, u8, u8); 19] = [
    (120, 2, 4),
    (124, 8, 8),
    (128, 17, 8),
    (132, 26, 10),
    (136, 34, 8),
    (140, 42, 10),
    (144, 51, 8),
    (149, 62, 8),
    (153, 71, 10),
    (157, 77, 4),
    (118, 2, 4),
    (126, 12, 16),
    (134, 29, 16),
    (142, 46, 16),
    (151, 66, 16),
    (159, 76, 4),
    (122, 10, 20),
    (138, 37, 34),
    (155, 68, 20),
];

/// Lo que está haciendo el wifi.
#[derive(Clone, Copy, Default)]
pub struct Wifi {
    pub conectado: bool,
    /// Con canal puesto y sin conexión todavía.
    pub conectando: bool,
    pub buscando: bool,
    pub g5: bool,
    /// Canal central y ancho (0: 20 MHz, 1: 40, 2: 80).
    pub canal: u8,
    pub ancho: u8,
    /// Durmiendo entre balizas.
    pub en_ahorro: bool,
    pub intervalo_baliza: u16,
    /// La peor señal entre las estaciones, de 0 a 100.
    pub senal: Option<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Estado {
    SinEnlace,
    EnlaceQuieto,
    Buscando,
    Ocupado,
}

#[derive(Default)]
struct Contadores {
    alta: u32,
    baja: u32,
    alta_tx: u16,
    alta_rx: u16,
    validos: bool,
}

/// Lo que hay que poner: caso de la tabla, caso del ritmo, si las ranuras van
/// de cuatro en cuatro y el turno alterno (cada cuántas balizas).
struct Plan {
    tabla: u8,
    ritmo: u8,
    cuatro: bool,
    alterno: Option<u8>,
}

fn plan(tabla: u8, ritmo: u8) -> Plan {
    Plan { tabla, ritmo, cuatro: false, alterno: None }
}

fn plan_de_cuatro(tabla: u8, ritmo: u8) -> Plan {
    Plan { tabla, ritmo, cuatro: true, alterno: None }
}

#[derive(Default)]
pub struct Bluetooth {
    casos: Option<&'static Casos>,
    compartida: bool,
    /// Del segundo al séptimo byte del último mensaje.
    info: [u8; 6],
    ausente: bool,
    callado: u8,
    contadores: Contadores,
    enlazando: u8,
    resto_busqueda: u8,
    multienlace_antes: bool,
    resto_multienlace: u8,
    recien_encendido: u8,
    entrada_de_baja_energia: bool,
    de_baja_energia: bool,
    ocupado: u8,
    ya_busco: bool,
    senal_buena: bool,
    // Lo que ya está puesto en el chip.
    tablon: u16,
    tabla: Option<(u32, u32)>,
    ritmo: Option<[u8; 5]>,
    alterno: Option<(u8, u32)>,
    ranuras: Option<bool>,
    canal_dicho: Option<[u8; 3]>,
    cck_alta: bool,
    /// Lo que había antes de acortar los reintentos.
    antes_de_limitar: Option<(u32, u32, u16, u8)>,
}

/// Las tablas del chip; `None` si no reparte (sin Bluetooth en la placa, o un
/// chip sin tablas de reparto).
fn casos_de(chip: Chip) -> Option<&'static Casos> {
    Some(match chip {
        Chip::R8723d => &coex_datos::R8723D,
        Chip::R8703b => &coex_datos::R8703B,
        Chip::R8821a => &coex_datos::R8821A,
        Chip::R8821c => &coex_datos::R8821C,
        Chip::R8822b => &coex_datos::R8822B,
        Chip::R8822c => &coex_datos::R8822C,
        Chip::R8812a | Chip::R8814a => return None,
    })
}

fn con_tablon(chip: Chip) -> bool {
    matches!(chip, Chip::R8723d | Chip::R8703b | Chip::R8821c | Chip::R8822b | Chip::R8822c)
}

impl Bluetooth {
    /// Tras `coex::iniciar`: se avisa que el wifi está y se pregunta qué hace
    /// el Bluetooth.
    pub fn nuevo(e: &mut Equipo, ef: &Efuse) -> Result<Bluetooth, Fallo> {
        let casos = casos_de(e.chip()).filter(|_| ef.coexistencia);
        let mut yo = Bluetooth { casos, compartida: ef.antena_compartida, ..Bluetooth::default() };
        if yo.casos.is_none() {
            return Ok(yo);
        }
        yo.tablon = ACTIVO | ENCENDIDO;
        if con_tablon(e.chip()) {
            e.regs.e16(TABLON, yo.tablon | AVISAR_BT);
        }
        yo.preguntar(e)?;
        Ok(yo)
    }

    pub fn activo(&self) -> bool {
        self.casos.is_some()
    }

    pub fn preguntar(&mut self, e: &mut Equipo) -> Result<(), Fallo> {
        if self.casos.is_none() || self.ausente {
            return Ok(());
        }
        ordenes::casilla(e, [PEDIR_INFO, 1, 0, 0, 0, 0, 0, 0])
    }

    /// Hay un Bluetooth encendido compartiendo la placa.
    pub fn presente(&self) -> bool {
        self.casos.is_some() && !self.ausente
    }

    /// El ritmo puesto reparte el tiempo a través del firmware y necesita el
    /// wifi despierto.
    pub fn exige_despierto(&self) -> bool {
        self.ritmo.is_some_and(|r| r[0] & 0x10 != 0 && r[0] & 0x20 == 0)
    }

    /// Atiende un mensaje sobre el Bluetooth; dice si hay que volver a decidir.
    pub fn mensaje(&mut self, e: &mut Equipo, datos: &[u8]) -> Result<bool, Fallo> {
        if self.casos.is_none() {
            return Ok(false);
        }
        let Some(&primero) = datos.first() else { return Ok(false) };
        match primero & 0x0f {
            DEL_TABLON => {
                let antes = self.ausente;
                self.mirar_si_esta(e)?;
                return Ok(antes != self.ausente);
            }
            DEL_FIRMWARE => return Ok(true),
            RESPUESTA | ESPONTANEO => {
                if self.ausente {
                    self.ausente = false;
                    self.recien_encendido = RECIEN_ENCENDIDO;
                }
            }
            // La calibración del Bluetooth y el eco del ritmo no cambian nada.
            _ => return Ok(false),
        }
        let mut nuevo = [0u8; 6];
        let Some(cuerpo) = datos.get(1..7) else { return Ok(false) };
        nuevo.copy_from_slice(cuerpo);
        if e.chip() == Chip::R8821a {
            nuevo[4] = 0;
        }
        if nuevo == self.info {
            return Ok(false);
        }
        let antes = self.info;
        self.info = nuevo;
        let [estado, _, _, extra, ..] = nuevo;
        if estado & BUSCANDO != antes[0] & BUSCANDO {
            self.resto_busqueda = if estado & BUSCANDO != 0 { 0 } else { RESTO_BUSQUEDA };
        }
        if extra & (1 << 2) != 0 {
            self.enlazando = if self.recien_encendido > 0 { 6 } else { 1 };
        }
        let multi = extra & (1 << 7) != 0;
        if !multi && self.multienlace_antes {
            self.resto_multienlace = RESTO_MULTIENLACE;
        }
        self.multienlace_antes = multi;
        // Qué es el aparato de baja energía que se anuncia.
        (self.entrada_de_baja_energia, self.de_baja_energia) = if e.chip() == Chip::R8822c {
            if estado & ENTRADA != 0 { (extra & 1 != 0, false) } else { (false, extra & 1 != 0) }
        } else if extra & 1 != 0 {
            let c = &self.contadores;
            let ranura = (nuevo[4] >> 4) & 3;
            let entrada = ranura == 1 && u32::from(c.alta_rx) + 100 < u32::from(c.alta_tx) && c.alta_rx < 100;
            (entrada, !entrada)
        } else {
            (false, false)
        };
        // El Bluetooth se reinició y olvidó lo que se le dijo.
        if extra & (1 << 1) != 0 {
            self.canal_dicho = None;
        }
        if extra & (1 << 3) != 0 && extra & (1 << 2) == 0 {
            ordenes::casilla(e, [NO_IGNORAR_WIFI, 0, 0, 0, 0, 0, 0, 0])?;
        }
        Ok(true)
    }

    fn leer_contadores(&mut self, e: &mut Equipo) -> Result<(), Fallo> {
        let alta = e.regs.l32(0x0770);
        let baja = e.regs.l32(0x0774);
        // Poner a cero y seguir contando.
        e.regs.e8(0x076e, (1 << 3) | (1 << 2));
        e.regs.comprobar("leer los contadores del Bluetooth")?;
        let (alta_tx, alta_rx) = (alta as u16, (alta >> 16) as u16);
        let (baja_tx, baja_rx) = (baja as u16, (baja >> 16) as u16);
        let tope = alta_rx > 60000 && alta_tx == 60000 && baja_rx > 60000 && baja_tx == 60000;
        self.contadores = Contadores {
            alta: u32::from(alta_tx) + u32::from(alta_rx),
            baja: u32::from(baja_tx) + u32::from(baja_rx),
            alta_tx,
            alta_rx,
            validos: !tope,
        };
        Ok(())
    }

    /// Con tablón, el Bluetooth dice si está; sin él (8821A), se deduce de que
    /// sus contadores se muevan.
    fn mirar_si_esta(&mut self, e: &mut Equipo) -> Result<(), Fallo> {
        let ausente = if con_tablon(e.chip()) {
            let v = e.regs.l16(TABLON);
            e.regs.comprobar("leer el tablón del Bluetooth")?;
            v & ENCENDIDO == 0
        } else {
            let c = &self.contadores;
            let quieto = (c.alta == 0 && c.baja == 0) || (c.alta == 2 * 0xffff && c.baja == 2 * 0xffff);
            self.callado = if quieto { self.callado.saturating_add(1) } else { 0 };
            self.callado >= 10
        };
        if ausente != self.ausente {
            self.ausente = ausente;
            self.recien_encendido = if ausente { 0 } else { RECIEN_ENCENDIDO };
        }
        Ok(())
    }

    /// Lo de cada segundo: contadores, presencia, tráfico y plazos.
    pub fn vuelta(&mut self, e: &mut Equipo, w: &Wifi, tramas: u32) -> Result<(), Fallo> {
        if self.casos.is_none() {
            return Ok(());
        }
        self.ocupado = if tramas > TRAMAS_DE_OCUPADO { RESTO_OCUPADO } else { self.ocupado.saturating_sub(1) };
        self.enlazando = self.enlazando.saturating_sub(1);
        self.resto_busqueda = self.resto_busqueda.saturating_sub(1);
        self.resto_multienlace = self.resto_multienlace.saturating_sub(1);
        self.recien_encendido = self.recien_encendido.saturating_sub(1);
        if !w.en_ahorro {
            self.leer_contadores(e)?;
        }
        self.mirar_si_esta(e)?;
        // El firmware del 8821A no avisa cuando se desconectan unos auriculares.
        if e.chip() == Chip::R8821a {
            self.preguntar(e)?;
        }
        self.correr(e, w)
    }

    fn estado(&self) -> Estado {
        let v = self.info[0];
        if v & BUSCANDO != 0 {
            Estado::Buscando
        } else if v & CON_ENLACE == 0 {
            Estado::SinEnlace
        } else if v == CON_ENLACE {
            Estado::EnlaceQuieto
        } else {
            Estado::Ocupado
        }
    }

    /// Perfiles en uso, si hay enlace: (voz, entrada, audio, red).
    fn perfiles(&self) -> (bool, bool, bool, bool) {
        let v = self.info[0];
        if v & CON_ENLACE == 0 {
            return (false, false, false, false);
        }
        (v & VOZ != 0, v & ENTRADA != 0, v & AUDIO != 0, v & RED != 0)
    }

    /// Elige el caso. Los números son los de las tablas: desde 100 con antenas
    /// aparte.
    fn elegir(&self, w: &Wifi, compartida: bool) -> Plan {
        let ocupado = self.ocupado > 0;
        let si = |una: Plan, dos: Plan| if compartida { una } else { dos };
        if w.g5 {
            return si(plan(0, 0), plan(100, 100));
        }
        let sin_conexion = si(plan(1, 0), plan(100, 100));
        let solo_wifi = si(plan(2, 0), plan(100, 100));
        if self.ausente {
            return if w.conectado { solo_wifi } else { sin_conexion };
        }
        if w.en_ahorro {
            return si(plan(28, 0), plan(100, 100));
        }
        let [estado_bt, reintento, _, extra, mas, _] = self.info;
        // La prueba de certificación del Bluetooth.
        if estado_bt == 0xff {
            return solo_wifi;
        }
        let (voz, entrada, audio, red) = self.perfiles();
        let cuantos = [voz, entrada, audio, red].into_iter().filter(|&p| p).count();
        let multi = extra & (1 << 7) != 0;
        let buscando_bt = estado_bt & BUSCANDO != 0;
        let llamando = reintento & (1 << 7) != 0;
        let audio_sonando = mas & (1 << 2) != 0;
        let esclavo = mas & (1 << 3) != 0;
        let ranura_entrada = (mas >> 4) & 3;
        let entrada_lenta = (mas >> 6) > 0 && ranura_entrada >= 2;
        let receptor_de_audio = self.info[5] & (1 << 7) != 0;
        let por_el_wifi = w.buscando || w.conectando;

        if self.enlazando > 0 {
            return si(
                match (ocupado, entrada && cuantos == 1) {
                    (true, true) => plan_de_cuatro(26, 20),
                    (true, false) => plan(26, 20),
                    (false, _) => plan(1, 0),
                },
                plan(if ocupado { 115 } else { 100 }, 100),
            );
        }
        if buscando_bt {
            let ritmo = if cuantos > 0 {
                10
            } else if w.conectando {
                6
            } else if !llamando {
                8
            } else {
                9
            };
            return if por_el_wifi {
                si(plan(15, ritmo), plan(114, 100 + ritmo))
            } else if ocupado {
                si(
                    match cuantos {
                        0 => plan(12, 18),
                        1 if !audio => plan_de_cuatro(12, 20),
                        _ => plan_de_cuatro(12, 26),
                    },
                    plan(114, 121),
                )
            } else if w.conectado {
                si(plan(9, 27), plan(101, 100))
            } else {
                si(plan(1, 0), plan(101, 100))
            };
        }
        let quieto = matches!(self.estado(), Estado::SinEnlace | Estado::EnlaceQuieto);
        let en_reposo = |yo: &Bluetooth| {
            si(
                if !ocupado {
                    plan(10, 3)
                } else if yo.estado() == Estado::SinEnlace {
                    plan(11, if yo.contadores.baja > 250 { 17 } else { 7 })
                } else {
                    plan(12, 7)
                },
                plan(112, if ocupado { 103 } else { 104 }),
            )
        };
        if quieto && w.conectado {
            return en_reposo(self);
        }
        if por_el_wifi {
            return si(
                if audio { plan_de_cuatro(if ocupado { 26 } else { 9 }, 11) } else { plan(9, 7) },
                if audio { plan_de_cuatro(112, 111) } else { plan(112, 107) },
            );
        }
        if !w.conectado {
            return sin_conexion;
        }
        // Conectado y con el Bluetooth en algo: según los perfiles.
        let senal = if self.senal_buena { 112 } else { 113 };
        let solo_audio = audio && !voz && !entrada && !red;
        match (audio, red, entrada, voz) {
            (false, false, false, false) => en_reposo(self),
            (false, false, false, true) => si(plan(10, 5), if multi { plan(112, 117) } else { plan(105, 100) }),
            // Entrada, con o sin voz.
            (false, false, true, _) => {
                let mucho = self.contadores.validos && self.contadores.baja > 360;
                if !compartida {
                    if self.de_baja_energia {
                        if self.ya_busco { plan(121, 102) } else { plan(122, 109) }
                    } else {
                        plan(113, if audio_sonando { 118 } else { 104 })
                    }
                } else if self.de_baja_energia {
                    if self.ya_busco { plan(26, 2) } else { plan(27, 9) }
                } else if audio_sonando {
                    plan(9, 18)
                } else if cuantos == 1 && multi && (mucho || esclavo || self.resto_multienlace > 0) {
                    plan(12, 26)
                } else if entrada_lenta && ocupado {
                    Plan { tabla: 32, ritmo: 27, cuatro: true, alterno: Some(1) }
                } else if self.entrada_de_baja_energia && ocupado {
                    plan(36, 0)
                } else {
                    plan(9, 9)
                }
            }
            // Audio solo, sin repartirse en varios enlaces.
            _ if solo_audio && !multi => {
                if receptor_de_audio {
                    si(plan(28, if ocupado { 20 } else { 26 }), plan(119, 120))
                } else {
                    si(plan_de_cuatro(if ocupado { 12 } else { 9 }, if ocupado { 13 } else { 14 }), plan_de_cuatro(112, senal))
                }
            }
            // Audio con entrada (o en varios enlaces con algún aparato de entrada).
            _ if audio && !red && (entrada || voz || mas >> 6 > 0) => {
                let tabla = if self.de_baja_energia { 26 } else { 9 };
                let ritmo_una = if !ocupado { 14 } else if entrada_lenta { 23 } else { 13 };
                si(
                    Plan { tabla, ritmo: ritmo_una, cuatro: true, alterno: (ocupado && entrada_lenta).then_some(1) },
                    plan_de_cuatro(if self.de_baja_energia { 121 } else { 113 }, senal),
                )
            }
            (false, true, false, false) => si(
                plan(if ocupado { 14 } else { 10 }, if ocupado { 17 } else { 20 }),
                plan(112, if ocupado { 117 } else { 119 }),
            ),
            (false, true, _, _) => si(plan(9, if ocupado { 18 } else { 19 }), plan(113, if ocupado { 117 } else { 119 })),
            // Audio con red (también el audio en varios enlaces sin entrada).
            (true, _, false, false) => si(
                plan(if ocupado { 14 } else { 10 }, if ocupado { 15 } else { 20 }),
                plan(112, if ocupado { 115 } else { 120 }),
            ),
            (true, _, _, _) => si(plan(10, if ocupado { 15 } else { 20 }), plan(113, if ocupado { 115 } else { 120 })),
        }
    }

    /// Decide con lo que se sabe y escribe solo lo que cambia.
    pub fn correr(&mut self, e: &mut Equipo, w: &Wifi) -> Result<(), Fallo> {
        let Some(casos) = self.casos else { return Ok(()) };
        self.ya_busco |= w.buscando;
        if let Some(s) = w.senal {
            let paso = if matches!(e.chip(), Chip::R8821a | Chip::R8821c) { 45 } else { 50 };
            self.senal_buena = if self.senal_buena { s >= paso } else { s >= paso + 2 };
        }
        let compartida = self.compartida;
        let p = self.elegir(w, compartida);
        self.avisar(e, w)?;
        self.ranuras_de(e, p.cuatro, w.intervalo_baliza)?;

        let indice = |caso: u8| usize::from(if compartida { caso } else { caso.saturating_sub(100) });
        let (tablas, ritmos) = if compartida { (casos.una, casos.ritmo_una) } else { (casos.dos, casos.ritmo_dos) };
        let alternaba = self.ritmo.is_some_and(|r| r[0] & 0x04 != 0);
        if let Some(&(bt, wifi)) = tablas.get(indice(p.tabla)) {
            if self.tabla != Some((bt, wifi)) {
                e.regs.e32(0x06c0, bt);
                e.regs.e32(0x06c4, wifi);
                e.regs.e32(0x06c8, 0xf0ff_ffff);
                self.tabla = Some((bt, wifi));
            }
            if let Some(cada) = p.alterno
                && self.alterno != Some((cada, wifi))
            {
                turno(e, CONTROL_TURNO_A, 1, wifi)?;
                turno(e, CONTROL_TURNO_B, cada, TURNO_ALTERNO)?;
            }
            self.alterno = p.alterno.map(|cada| (cada, wifi));
        }
        if let Some(&r) = ritmos.get(indice(p.ritmo))
            && self.ritmo != Some(r)
        {
            ordenes::casilla(e, [RITMO_TDMA, r[0], r[1], r[2], r[3], r[4], 0, 0])?;
            self.ritmo = Some(r);
            // Al dejar el ritmo alterno, el firmware vuelve a la tabla puesta.
            if alternaba
                && r[0] & 0x04 == 0
                && let Some((_, wifi)) = self.tabla
            {
                turno(e, CONTROL_TURNO_A, 1, wifi)?;
            }
        }
        self.limitar(e, !w.g5 && !self.ausente && self.estado() != Estado::SinEnlace)?;
        e.regs.comprobar("repartir la antena con el Bluetooth")
    }

    /// El tablón, el canal que usa el wifi y la prioridad de lo recibido en CCK.
    fn avisar(&mut self, e: &mut Equipo, w: &Wifi) -> Result<(), Fallo> {
        let chip = e.chip();
        if con_tablon(chip) {
            let mut v = self.tablon | ACTIVO | ENCENDIDO;
            let ocupado = self.ocupado > 0;
            let (_, _, audio, _) = self.perfiles();
            let multi = self.info[3] & (1 << 7) != 0;
            let por_lo_suyo = w.buscando || w.conectando || ocupado;
            v = if por_lo_suyo { v | OCUPADO_EN_LO_SUYO } else { v & !OCUPADO_EN_LO_SUYO };
            let buscando_bt = self.info[0] & BUSCANDO != 0 || self.resto_busqueda > 0;
            let tdma = ocupado && !(audio && (buscando_bt || multi));
            v = if tdma { v | CON_TDMA } else { v & !CON_TDMA };
            if w.g5 {
                // En 8821C y 8822B el bit significa lo contrario.
                v = if matches!(chip, Chip::R8821c | Chip::R8822b) { v | FIJAR_2M } else { v & !FIJAR_2M };
            }
            if w.en_ahorro {
                v &= !ACTIVO;
            }
            if v != self.tablon {
                self.tablon = v;
                e.regs.e16(TABLON, v | AVISAR_BT);
            }
        }
        // Para que el Bluetooth esquive el canal del wifi. Con antena
        // compartida en 2,4 GHz no hace falta: se turnan.
        let mut canal = [0u8; 3];
        if w.conectado && w.canal != 0 {
            if w.canal <= 14 {
                if !self.compartida {
                    let (de_20, de_40) = if matches!(chip, Chip::R8723d | Chip::R8703b | Chip::R8821a) { (0x20, 0x30) } else { (0x24, 0x36) };
                    canal = [1, w.canal, if w.ancho == 1 { de_40 } else { de_20 }];
                }
            } else if chip == Chip::R8822b
                && let Some(&(_, salta, ancho)) = SALTOS_5G.iter().find(|s| s.0 == w.canal)
            {
                canal = [3, salta, ancho];
            }
        }
        if self.canal_dicho != Some(canal) {
            ordenes::casilla(e, [CANAL_DEL_WIFI, canal[0], canal[1], canal[2], 0, 0, 0, 0])?;
            self.canal_dicho = Some(canal);
        }
        let cck = w.conectado && !w.g5;
        if cck != self.cck_alta {
            self.cck_alta = cck;
            // Bit 28 de la máscara de prioridades: lo recibido en CCK.
            if cck {
                e.regs.poner8(0x06cf, 1 << 4);
            } else {
                e.regs.quitar8(0x06cf, 1 << 4);
            }
        }
        Ok(())
    }

    /// El tamaño de la ranura TDMA según el ritmo de balizas.
    fn ranuras_de(&mut self, e: &mut Equipo, cuatro: bool, intervalo: u16) -> Result<(), Fallo> {
        if self.ranuras == Some(cuatro) {
            return Ok(());
        }
        let valor = if cuatro && intervalo < 120 {
            0xc1
        } else if intervalo > 0 && intervalo < 80 {
            100u16.div_ceil(intervalo).min(0x3f) as u8
        } else if intervalo >= 180 {
            let veces = intervalo / 100;
            let veces = if intervalo % 100 <= 80 { veces.saturating_sub(1) } else { veces };
            veces.min(0x3f) as u8 | 0x80
        } else {
            0x01
        };
        ordenes::casilla(e, [CONTROL, CONTROL_RANURAS, valor, 0, 0, 0, 0, 0])?;
        self.ranuras = Some(cuatro);
        Ok(())
    }

    /// Con un enlace de Bluetooth en 2,4 GHz, pocos reintentos y agregados
    /// cortos: lo que el árbitro corta se vuelve a mandar pronto.
    fn limitar(&mut self, e: &mut Equipo, si: bool) -> Result<(), Fallo> {
        if !con_tablon(e.chip()) || si == self.antes_de_limitar.is_some() {
            return Ok(());
        }
        if si {
            let antes = (e.regs.l32(0x0430), e.regs.l32(0x0434), e.regs.l16(0x042a), e.regs.l8(0x0455));
            e.regs.comprobar("leer los reintentos del envío")?;
            self.antes_de_limitar = Some(antes);
            e.regs.poner8(0x045e, 1 << 3);
            e.regs.poner8(0x0426, 0x0f);
            e.regs.e16(0x042a, 0x0808);
            e.regs.e32(0x0430, 0x0100_0000);
            e.regs.e32(0x0434, 0x0403_0201);
            e.regs.e8(0x0455, 0x20);
        } else if let Some((bajo, alto, reintentos, tiempo)) = self.antes_de_limitar.take() {
            e.regs.quitar8(0x045e, 1 << 3);
            e.regs.quitar8(0x0426, 0x0f);
            e.regs.e16(0x042a, reintentos);
            e.regs.e32(0x0430, bajo);
            e.regs.e32(0x0434, alto);
            e.regs.e8(0x0455, tiempo);
        }
        Ok(())
    }
}

/// Las tablas de un ritmo alterno, que el firmware cambia solo.
fn turno(e: &mut Equipo, cual: u8, cada: u8, tabla: u32) -> Result<(), Fallo> {
    let t = tabla.to_le_bytes();
    ordenes::casilla(e, [CONTROL, cual, cada, t[0], t[1], t[2], t[3], 0])
}
