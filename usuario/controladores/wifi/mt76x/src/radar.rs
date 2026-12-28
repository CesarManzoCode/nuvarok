//! La detección de radar del MT76x2 y del MT76x0 por PCIe. El BBP tiene cuatro
//! motores que reconocen patrones solos y una cola de pulsos sueltos, en la que
//! aquí se busca una repetición regular.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use alloc::format;

use controlador::Fallo;
use controlador::familias::wifi::{Ancho, Canal, Evento, Modo};
use mediatek_wifi::radar::{hay_region, pide_vigilar};
use mediatek_wifi::registros::Bus;

use crate::chip::{Chip, ahora};
use crate::eeprom::LeerEeprom;
use crate::medio::Medio;
use crate::phy::bbp;

/// Cada cuánto se repasa el detector.
pub const PASO_NS: i64 = 50_000_000;

// Bancos del BBP.
const IBI: u32 = 0x2100;
const AGC: u32 = 0x2300;
const DFS: u32 = 0x2a00;
/// El reloj libre del chip, en µs.
const RELOJ_LIBRE: u32 = 0x1110;

/// Lo que se le dice a un motor. Los tiempos van en las unidades del BBP.
#[derive(Clone, Copy)]
struct Molde {
    modo: u8,
    largo: u16,
    energia: (u16, u16),
    ancho: (u16, u16),
    margen_ancho: u16,
    periodo: (u32, u32),
    margen_periodo: u16,
    rafaga: (u32, u32),
    caducidad: u32,
    salto: u16,
}

#[allow(clippy::too_many_arguments)]
const fn molde(
    modo: u8,
    largo: u16,
    energia: (u16, u16),
    ancho: (u16, u16),
    margen_ancho: u16,
    periodo: (u32, u32),
    margen_periodo: u16,
    caducidad: u32,
    salto: u16,
) -> Molde {
    Molde { modo, largo, energia, ancho, margen_ancho, periodo, margen_periodo, rafaga: (0, 0x7fff_ffff), caducidad, salto }
}

const VACIO: Molde = Molde {
    modo: 0,
    largo: 0,
    energia: (0, 0),
    ancho: (0, 0),
    margen_ancho: 0,
    periodo: (0, 0),
    margen_periodo: 0,
    rafaga: (0, 0),
    caducidad: 0,
    salto: 0,
};

const ETSI: [Molde; 4] = [
    molde(0, 8, (2, 15), (106, 150), 10, (4900, 100_096), 10, 0x15_5cc0, 0x19cc),
    molde(0, 40, (4, 59), (96, 380), 150, (4900, 100_096), 40, 0x15_5cc0, 0x19cc),
    molde(3, 60, (20, 46), (300, 640), 80, (4900, 10_100), 80, 0x15_5cc0, 0x19dd),
    molde(8, 8, (2, 9), (106, 150), 32, (4900, 296_704), 32, 0x21_91c0, 0x15cc),
];

/// El motor de los pulsos largos de FCC y Japón lleva la ráfaga acotada.
const fn con_rafaga(mut m: Molde) -> Molde {
    m.rafaga = (0x393_8700, 0x57b_cf00);
    m
}

const FCC: [Molde; 4] = [
    molde(0, 8, (2, 12), (106, 150), 5, (2900, 80_100), 5, 0xf_e808, 0x13dc),
    molde(0, 8, (2, 7), (106, 140), 5, (27_600, 27_900), 5, 0xf_e808, 0x19dd),
    molde(0, 40, (4, 54), (96, 480), 150, (2900, 80_100), 40, 0xf_e808, 0x12cc),
    con_rafaga(molde(2, 60, (15, 63), (640, 2080), 32, (19_600, 40_200), 32, 0xf_e808, 0x1289)),
];
/// En 80 MHz cambia el primer motor.
const FCC_80: Molde = molde(0, 8, (2, 14), (106, 150), 15, (2900, 80_100), 15, 0xf_e808, 0x16cc);

const JAPON_W56: [Molde; 4] = [
    molde(0, 8, (2, 7), (106, 150), 5, (2900, 80_100), 5, 0x14_c080, 0x13dc),
    molde(0, 8, (2, 7), (106, 140), 5, (27_600, 27_900), 5, 0x14_c080, 0x19dd),
    molde(0, 40, (4, 44), (96, 480), 150, (2900, 80_100), 40, 0x14_c080, 0x12cc),
    con_rafaga(molde(2, 60, (15, 48), (940, 2080), 32, (19_600, 40_200), 32, 0x14_c080, 0x1289)),
];
const JAPON_W56_80: Molde = molde(0, 8, (2, 9), (106, 150), 15, (2900, 80_100), 15, 0x14_c080, 0x16cc);

const JAPON_W53: [Molde; 4] = [
    molde(0, 8, (2, 9), (106, 150), 20, (28_400, 77_000), 20, 0x14_c080, 0x16cc),
    VACIO,
    molde(0, 40, (4, 44), (96, 200), 150, (28_400, 77_000), 60, 0x14_c080, 0x16cc),
    VACIO,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dominio {
    Fcc,
    Etsi,
    Japon,
    /// Japón entre 5250 y 5350 MHz.
    JaponBajo,
}

fn dominio(region: u8, canal: &Canal) -> Dominio {
    match region {
        2 => Dominio::Etsi,
        3 if (5250..=5350).contains(&canal.primario) => Dominio::JaponBajo,
        3 => Dominio::Japon,
        _ => Dominio::Fcc,
    }
}

#[derive(Clone, Copy)]
struct Pulso {
    ts: u32,
    ancho: u16,
    llegada: i64,
}

/// Pulsos que se repiten cada `periodo`.
struct Secuencia {
    motor: u8,
    periodo: u32,
    primero: u32,
    ultimo: u32,
    cuenta: u16,
}

/// Los pulsos que se guardan por cola y las secuencias a medias.
const PULSOS: usize = 256;
const SECUENCIAS: usize = 128;
/// Con más pulsos que estos en una secuencia, es un radar.
const UMBRAL: u16 = 6;
/// Lo que vive un pulso guardado.
const VENTANA_NS: i64 = 200_000_000;

pub struct Detector {
    dominio: Dominio,
    /// El de los motores 0 y 1, y el del 2.
    pulsos: [VecDeque<Pulso>; 2],
    secuencias: Vec<Secuencia>,
    ultimo_ts: u32,
    /// Pulsos largos: cuándo fue el último y cuántos van seguidos.
    largo_ts: u32,
    largos: u8,
}

/// Cuántas veces cabe `paso` en `valor`, con `margen`; 0 si no es múltiplo.
fn multiplo(valor: u32, paso: u32, margen: u32) -> u32 {
    if paso == 0 {
        return 0;
    }
    if valor.abs_diff(paso) <= margen {
        return 1;
    }
    let (veces, resto) = (valor / paso, valor % paso);
    if resto <= margen {
        veces
    } else if paso - resto <= margen {
        veces.saturating_add(1)
    } else {
        0
    }
}

/// Carga los motores para `canal` y los pone a mirar.
fn cargar<B: Bus + ?Sized>(m: &mut B, dominio: Dominio, canal: &Canal) {
    let mut moldes = match dominio {
        Dominio::Fcc => FCC,
        Dominio::Etsi => ETSI,
        Dominio::Japon => JAPON_W56,
        Dominio::JaponBajo => JAPON_W53,
    };
    if canal.ancho == Ancho::M80 {
        match dominio {
            Dominio::Fcc => moldes[0] = FCC_80,
            Dominio::Japon => moldes[0] = JAPON_W56_80,
            Dominio::Etsi | Dominio::JaponBajo => {}
        }
    }
    // Retardo, ganancia y tiempo de caída comunes; el final de paquete, todo.
    m.escribir(bbp(DFS, 2), 0x0000_3f02);
    m.escribir(bbp(DFS, 3), 0x00ff_0000);
    for (i, x) in moldes.iter().enumerate() {
        m.escribir(bbp(DFS, 0), i as u32);
        m.escribir(bbp(DFS, 4), u32::from(x.largo & 0x1ff) << 16 | u32::from(x.modo & 0xf));
        m.escribir(bbp(DFS, 5), u32::from(x.energia.1 & 0xfff) << 16 | u32::from(x.energia.0 & 0xfff));
        m.escribir(bbp(DFS, 7), x.periodo.0);
        m.escribir(bbp(DFS, 9), x.periodo.1);
        m.escribir(bbp(DFS, 11), x.rafaga.0);
        m.escribir(bbp(DFS, 13), x.rafaga.1);
        m.escribir(bbp(DFS, 14), u32::from(x.ancho.1 & 0xfff) << 16 | u32::from(x.ancho.0 & 0xfff));
        m.escribir(bbp(DFS, 15), u32::from(x.margen_ancho) << 16 | u32::from(x.margen_periodo));
        m.escribir(bbp(DFS, 17), x.caducidad);
        m.escribir(bbp(DFS, 30), u32::from(x.salto));
    }
    m.escribir(bbp(DFS, 1), 0xf);
    // La cola de pulsos, abierta.
    m.escribir(bbp(DFS, 36), 0x3);
    m.escribir(bbp(DFS, 0), 0xf << 16);
    m.escribir(bbp(IBI, 11), 0x0c35_0001);
}

/// Apaga los motores. `uno`: MT7610 o MT7630.
pub fn apagar<B: Bus + ?Sized>(m: &mut B, uno: bool) {
    m.escribir(bbp(DFS, 0), 0);
    m.escribir(bbp(DFS, 1), 0xf);
    m.escribir(bbp(IBI, 11), if uno { 0x0fde_8081 } else { 0 });
}

/// Acomoda el control de ganancia al detector; hay que repetirlo cada vez que
/// se cambia la ganancia.
pub fn ajustar_agc<B: Bus + ?Sized>(m: &mut B, cero: bool) {
    let (agc8, agc4) = (m.leer(bbp(AGC, 8)), m.leer(bbp(AGC, 4)));
    let paso = (agc8 & 0x0000_7e00) >> 9;
    let agc4 = (agc4 & !0x1f00_0000).wrapping_add(((paso + 1) >> 1) << 24);
    m.escribir(bbp(AGC, 4), agc4);
    let umbral = ((agc4 >> 16) & 0x3f).wrapping_add(paso).wrapping_sub((agc8 & 0x38) >> 3);
    m.escribir(bbp(DFS, 31), umbral << 16 | 0x0307);
    if cero {
        m.escribir(bbp(DFS, 0), 0);
        m.escribir(bbp(DFS, 0), 0xf << 16);
    } else {
        m.escribir(bbp(DFS, 32), 0x0004_0071);
    }
}

impl Detector {
    /// Arranca la detección en `canal`, con la región `region` (`Region::radar`).
    fn nuevo(dominio: Dominio) -> Detector {
        Detector { dominio, pulsos: [VecDeque::new(), VecDeque::new()], secuencias: Vec::new(), ultimo_ts: 0, largo_ts: 0, largos: 0 }
    }

    pub fn empezar<B: Bus + ?Sized>(m: &mut B, region: u8, canal: &Canal) -> Detector {
        let dominio = dominio(region, canal);
        cargar(m, dominio, canal);
        Detector::nuevo(dominio)
    }

    fn olvidar<B: Bus + ?Sized>(&mut self, m: &mut B) {
        m.escribir(bbp(DFS, 1), 0xf);
        for c in &mut self.pulsos {
            c.clear();
        }
        self.secuencias.clear();
    }

    /// Los límites del periodo de repetición y el margen con que se compara.
    fn limites(&self) -> (u32, u32, u32) {
        match self.dominio {
            Dominio::Fcc => (2998, (28_570 << 1) + 1000, 4),
            Dominio::Etsi => (4480, 133_333 + 125_000 + 117_647 + 1000, 16),
            Dominio::Japon | Dominio::JaponBajo => (28_498, (80_000 << 1) + 1000, 4),
        }
    }

    /// Lo que pueden diferir los anchos de dos pulsos del mismo radar.
    fn holgura_de_ancho(&self, motor: u8, suma: u32) -> u32 {
        match self.dominio {
            Dominio::Etsi if motor == 2 => suma >> 6,
            Dominio::Etsi => if suma < 620 { 24 } else { 8 },
            _ => if suma < 600 { 8 } else { suma >> 3 },
        }
    }

    /// Mete un pulso en las secuencias; true si alguna ya es un radar.
    fn anotar(&mut self, motor: u8, p: Pulso) -> bool {
        let (minimo, maximo, margen) = self.limites();
        let cola = usize::from(motor == 2);
        // Primero, las que ya iban.
        let mut larga = 0;
        for s in self.secuencias.iter_mut().filter(|s| s.motor == motor) {
            if multiplo(p.ts.wrapping_sub(s.ultimo), s.periodo, margen) > 0 {
                s.ultimo = p.ts;
                s.cuenta = s.cuenta.saturating_add(1);
                larga = larga.max(s.cuenta);
            }
        }
        // Y las que este pulso forma con los de antes, del más nuevo al más viejo.
        let mut nuevas = Vec::new();
        for (i, q) in self.pulsos[cola].iter().enumerate().rev() {
            let periodo = p.ts.wrapping_sub(q.ts);
            let holgura = self.holgura_de_ancho(motor, u32::from(p.ancho) + u32::from(q.ancho));
            if u32::from(p.ancho.abs_diff(q.ancho)) > holgura || periodo < minimo {
                continue;
            }
            if periodo > maximo {
                break;
            }
            let (mut primero, mut cuenta) = (q.ts, 2u16);
            for r in self.pulsos[cola].iter().take(i).rev() {
                if multiplo(p.ts.wrapping_sub(r.ts), periodo, margen) > 0 {
                    primero = r.ts;
                    cuenta = cuenta.saturating_add(1);
                }
            }
            if cuenta > larga {
                nuevas.push(Secuencia { motor, periodo, primero, ultimo: p.ts, cuenta });
            }
        }
        self.secuencias.extend(nuevas);
        let sobran = self.secuencias.len().saturating_sub(SECUENCIAS);
        self.secuencias.drain(..sobran);
        if self.pulsos[cola].len() >= PULSOS {
            self.pulsos[cola].pop_front();
        }
        self.pulsos[cola].push_back(p);
        self.secuencias.iter().any(|s| s.cuenta > UMBRAL)
    }

    /// Vacía la cola de pulsos del BBP.
    fn leer_pulsos<B: Bus + ?Sized>(&mut self, m: &mut B, ahora: i64) -> bool {
        m.escribir(bbp(DFS, 36), 0x2);
        let mut visto = false;
        for _ in 0..64 {
            // Tres lecturas seguidas del mismo registro: motor, instante y ancho.
            let primera = m.leer(bbp(DFS, 37));
            if primera == u32::MAX {
                break;
            }
            let motor = if primera & 1 << 31 != 0 { 2 } else { 0 };
            let ts = m.leer(bbp(DFS, 37)) & 0x3f_ffff;
            let ancho = (m.leer(bbp(DFS, 37)) & 0xfff) as u16;
            // El reloj de los pulsos dio la vuelta: se empieza de cero.
            if self.ultimo_ts > ts {
                self.olvidar(m);
            }
            self.ultimo_ts = ts;
            // El eco de un pulso ancho en el motor 2 no cuenta.
            if motor == 2 && self.pulsos[1].back().is_some_and(|x| ts.wrapping_sub(x.ts) < 2000 && x.ancho >= 200) {
                continue;
            }
            if self.anotar(motor, Pulso { ts, ancho, llegada: ahora }) {
                visto = true;
                break;
            }
        }
        m.escribir(bbp(DFS, 36), 0x3);
        for c in &mut self.pulsos {
            while c.front().is_some_and(|p| ahora.saturating_sub(p.llegada) >= VENTANA_NS) {
                c.pop_front();
            }
        }
        visto
    }

    /// Pulsos modulados (largos): más de ocho con menos de 12 s entre ellos.
    fn pulso_largo<B: Bus + ?Sized>(&mut self, m: &mut B) -> bool {
        let t = m.leer(RELOJ_LIBRE);
        let paso = t.wrapping_sub(self.largo_ts);
        self.largo_ts = t;
        if paso > 12 << 20 {
            self.largos = 1;
            return false;
        }
        self.largos = self.largos.saturating_add(1);
        self.largos > 8
    }

    /// Si lo que un motor dice haber visto es de verdad un radar.
    fn es_radar<B: Bus + ?Sized>(&mut self, m: &mut B, motor: usize, p: u32, w: u32) -> bool {
        if p == 0 || w == 0 {
            return false;
        }
        let entre = |a: u32, b: u32| (a..=b).contains(&p);
        match self.dominio {
            Dominio::Etsi => motor < 3 && (entre(4900, 10_200) || entre(12_400, 100_100)),
            Dominio::JaponBajo => w <= 130 && (entre(28_360, 28_700) || entre(76_900, 76_940)),
            Dominio::Fcc | Dominio::Japon if motor == 3 => self.pulso_largo(m),
            Dominio::Fcc => {
                if w < 120 {
                    entre(2900, 4700) || entre(6400, 6800) || entre(10_200, 61_600)
                } else if w < 130 {
                    entre(2900, 61_600)
                } else {
                    entre(3500, 10_100)
                }
            }
            Dominio::Japon => {
                if w < 120 {
                    entre(2900, 4700) || entre(6400, 6800) || entre(27_560, 27_960) || entre(28_360, 28_700) || entre(79_900, 80_100)
                } else if w < 130 {
                    entre(2900, 10_100) || entre(27_560, 27_960) || entre(28_360, 28_700) || entre(79_900, 80_100)
                } else {
                    entre(3900, 10_100)
                }
            }
        }
    }

    /// Lo que se hace cada `PASO_NS`; true si hay un radar.
    pub fn repasar<B: Bus + ?Sized>(&mut self, m: &mut B, ahora: i64) -> bool {
        if self.leer_pulsos(m, ahora) {
            self.olvidar(m);
            return true;
        }
        let avisos = m.leer(bbp(DFS, 1));
        if avisos == u32::MAX || avisos & 0xf == 0 {
            return false;
        }
        for motor in 0..4 {
            if avisos & 1 << motor == 0 {
                continue;
            }
            m.escribir(bbp(DFS, 0), 0xf << 16 | motor as u32);
            let (periodo, ancho) = (m.leer(bbp(DFS, 19)), m.leer(bbp(DFS, 20)));
            if self.es_radar(m, motor, periodo, ancho) {
                self.olvidar(m);
                return true;
            }
        }
        m.escribir(bbp(DFS, 1), 0xf);
        false
    }
}

// --- En el chip ---------------------------------------------------------------

/// El canal que se vigila.
pub struct Vigia {
    pub canal: Canal,
    /// Mientras se oye antes de usar el canal, cuándo se cumple.
    pub hasta: Option<i64>,
    detector: Detector,
    /// Cuándo toca el próximo repaso.
    proximo: i64,
    /// Se vio un radar: no se mira más hasta que se deje el canal.
    visto: bool,
}

impl<M: Medio + LeerEeprom> Chip<M> {
    /// Los motores solo interrumpen y se atienden por PCIe.
    pub fn detecta_radar(&self) -> bool {
        !self.m.es_usb() && self.chip != 0x7630 && self.ee.bandas().1
    }

    fn apagar_detector(&mut self) {
        apagar(&mut self.m, matches!(self.chip, 0x7610 | 0x7630));
    }

    /// Todavía se está oyendo `canal`: nada que emita puede correr en él.
    pub fn oyendo(&self, canal: &Canal) -> bool {
        self.vigia.as_ref().is_some_and(|v| v.hasta.is_some() && v.canal == *canal)
    }

    /// El detector está mirando el canal en que está la radio.
    pub fn mirando(&self) -> bool {
        self.vigia.as_ref().is_some_and(|v| !v.visto && self.canal == Some(v.canal))
    }

    /// Cuándo toca repasar el detector.
    pub fn plazo_de_radar(&self) -> Option<i64> {
        self.vigia.as_ref().filter(|_| self.mirando() && self.recorrido.is_none()).map(|v| v.proximo)
    }

    /// Cambiar de canal deja los motores como estén: se vuelven a poner.
    pub fn reponer_detector(&mut self, canal: &Canal) {
        if !self.detecta_radar() {
            return;
        }
        let region = self.region.as_ref().map_or(0, |r| r.radar);
        if self.vigia.as_ref().is_some_and(|v| !v.visto && v.canal == *canal) {
            let detector = Detector::empezar(&mut self.m, region, canal);
            ajustar_agc(&mut self.m, self.cero);
            if let Some(v) = &mut self.vigia {
                v.detector = detector;
            }
        } else {
            self.apagar_detector();
        }
    }

    pub fn dejar_de_vigilar(&mut self) {
        if self.vigia.take().is_some() {
            self.apagar_detector();
        }
    }

    /// Sintoniza `canal` y lo vigila; `hasta`: el plazo, si antes hay que oír.
    fn empezar_a_vigilar(&mut self, canal: Canal, hasta: Option<i64>) -> Result<(), Fallo> {
        let region = self.region.as_ref().map_or(0, |r| r.radar);
        // El estado va antes del cambio de canal, para que no calibre emitiendo.
        let detector = Detector::nuevo(dominio(region, &canal));
        self.vigia = Some(Vigia { canal, hasta, detector, proximo: ahora().saturating_add(PASO_NS), visto: false });
        self.sintonizar(&canal, false)
    }

    pub fn oir_radar(&mut self, canal: &Canal, ms: u32) -> Result<(), Fallo> {
        if !self.detecta_radar() {
            return Err(Fallo::no_soportado("buscar radares con este chip"));
        }
        if !hay_region(self.region.as_ref()) {
            return Err(Fallo::no_soportado("buscar radares sin saber la región"));
        }
        let hasta = ahora().saturating_add(i64::from(ms) * 1_000_000);
        if let Err(f) = self.empezar_a_vigilar(*canal, Some(hasta)) {
            self.dejar_de_vigilar();
            return Err(f);
        }
        Ok(())
    }

    /// El canal con radar en que hay un punto de acceso andando.
    fn punto_con_radar(&self) -> Option<Canal> {
        self.vifs.iter().find_map(|v| {
            let c = v.contexto.filter(|_| v.modo == Modo::PuntoAcceso && v.baliza.is_some())?;
            let canal = self.contextos.iter().find(|(i, _)| *i == c).map(|(_, c)| *c)?;
            Some(canal).filter(|c| self.canal == Some(*c) && pide_vigilar(self.region.as_ref(), c))
        })
    }

    /// Lo que toca según el tiempo y dónde está la radio.
    pub fn vigilar_radar(&mut self, t: i64) {
        if !self.detecta_radar() {
            return;
        }
        // Irse del canal mientras se oye deja la escucha sin valor.
        if self.vigia.as_ref().is_some_and(|v| v.hasta.is_some() && self.canal != Some(v.canal)) {
            self.dejar_de_vigilar();
        }
        if self.recorrido.is_some() {
            return;
        }
        match self.vigia.as_ref().map(|v| (v.canal, v.hasta)) {
            Some((canal, Some(hasta))) => {
                if t >= hasta {
                    if let Some(v) = &mut self.vigia {
                        v.hasta = None;
                    }
                    // Ahora sí, con las calibraciones de envío.
                    match self.sintonizar(&canal, false) {
                        Ok(()) => self.eventos.push(Evento::CanalLibre { mhz: canal.primario }),
                        Err(f) => self.diario.avisar(format!("volver al canal tras oír los radares: {}", f)),
                    }
                }
            }
            actual => match (self.punto_con_radar(), actual) {
                (None, Some(_)) => self.dejar_de_vigilar(),
                (Some(c), a) if a.is_none_or(|(canal, _)| canal != c) => {
                    if let Err(f) = self.empezar_a_vigilar(c, None) {
                        self.diario.avisar(format!("vigilar radares: {}", f));
                    }
                }
                _ => {}
            },
        }
        if !self.mirando() {
            return;
        }
        let Some(v) = self.vigia.as_mut().filter(|v| t >= v.proximo) else { return };
        v.proximo = t.saturating_add(PASO_NS);
        if v.detector.repasar(&mut self.m, t) {
            v.visto = true;
            let mhz = v.canal.primario;
            self.apagar_detector();
            self.eventos.push(Evento::Radar { mhz });
        }
    }
}

