//! Diversidad de LNA de las tarjetas de una sola cadena (AR9285, AR9485 y
//! QCA9565): el chip oye por una combinación principal y prueba otra; con lo
//! que mide cada trama recibida el equipo decide cuál dejar (I-096).

use biblioteca::tiempo::Instante;

use super::Ath9;
use super::desc::Recibida;

// Las cuatro combinaciones de los dos LNA.
const MENOS: u8 = 0;
const LNA2: u8 = 1;
const LNA1: u8 = 2;
const MAS: u8 = 3;

/// Cuántas tramas de cada cien deben llegar por la otra para preferirla.
const RAZON: i32 = 30;
const RAZON_ESTRICTA: i32 = 20;
/// Las mismas cuando la otra llega floja.
const RAZON_FLOJA: i32 = 50;
const VENTAJA_ALTA: i32 = -4;
const VENTAJA_MEDIA: i32 = -2;
const VENTAJA_BAJA: i32 = 2;
const PLAZO_CORTO_MS: u64 = 50;
const TRAMAS_CORTAS: u32 = 0x100;
const TRAMAS: u32 = 0x200;
/// Vueltas entre exploraciones, y con cuántas ya hechas se empieza.
const VUELTAS: u32 = 100;
const VUELTAS_HECHAS: u32 = 95;

const REG_9285: u32 = 0x99ac;
const REG_9003: u32 = 0x9e28;
const DEF_ANTENNA: u32 = 0x8058;
const SESGO: u32 = 0x0000_7e00;
const OTRA: u32 = 0x0600_0000;
const PRINCIPAL: u32 = 0x1800_0000;
const TABLAS: u32 = 0x6000_0000;

/// Lo que hay puesto en el chip y las reglas de esa tarjeta.
#[derive(Clone, Copy)]
struct Puesta {
    principal: u8,
    otra: u8,
    sesgo: u8,
    /// Ventaja que necesita LNA2 para ser el principal.
    cambio: i32,
    /// Cuánto puede quedar por debajo la otra sin explorar.
    margen: i32,
    grupo: u8,
}

#[derive(Default)]
struct Cuenta {
    tramas: u32,
    principales: i64,
    otras: i64,
    por_la_otra: u32,
}

#[derive(Default)]
pub struct Diversidad {
    activa: bool,
    vueltas: u32,
    cuenta: Cuenta,
    explorando: bool,
    por_empezar: bool,
    otra_sirve: bool,
    paso: u32,
    base: u8,
    primera: u8,
    segunda: u8,
    gana_primera: bool,
    gana_segunda: bool,
    rssi_lna1: i32,
    rssi_lna2: i32,
    rssi_suma: i32,
    rssi_resta: i32,
    rssi_de_primera: i32,
    rssi_de_segunda: i32,
    desde: Option<Instante>,
    antena: u8,
    seguidas_de_otra: u8,
}

/// Los promedios de una vuelta.
#[derive(Clone, Copy)]
struct Medido {
    razon: i32,
    principal: i32,
    otra: i32,
    tramas: u32,
}

fn sola(c: u8) -> bool {
    c == LNA1 || c == LNA2
}

fn contraria(c: u8) -> u8 {
    if c == LNA2 { LNA1 } else { LNA2 }
}

impl Diversidad {
    fn umbrales(&self, otra: i32) -> (i32, i32) {
        if otra >= 0 { (RAZON, RAZON_ESTRICTA) } else { (RAZON_FLOJA, RAZON_FLOJA) }
    }

    /// Si la otra combinación ha sido mejor que la principal de la vuelta.
    fn gana(&self, m: Medido, estricta: i32) -> bool {
        let (ventaja, minima) = match self.base {
            LNA1 => (VENTAJA_ALTA, VENTAJA_BAJA),
            LNA2 => (VENTAJA_MEDIA, VENTAJA_BAJA),
            _ => (VENTAJA_ALTA, 0),
        };
        m.tramas > 50
            && (m.otra > m.principal + minima
                || m.razon >= estricta && m.otra >= 0 && m.otra > m.principal + ventaja)
    }

    /// Si conviene intercambiar ya, sin explorar.
    fn conviene_cambiar(p: &Puesta, m: Medido, razon_minima: i32) -> bool {
        let uno = p.principal == LNA2 && p.otra == LNA1;
        let dos = p.principal == LNA1 && p.otra == LNA2;
        match p.grupo {
            0 => m.razon > RAZON,
            g => {
                let (a, b) = if g == 3 { (-3, 3) } else { (-5, -2) };
                m.otra >= 4
                    && (uno && m.otra >= m.principal + a || dos && m.otra >= m.principal + b || m.razon > razon_minima)
            }
        }
    }

    fn intercambiar(&self, p: &mut Puesta, m: Medido, razon_minima: i32) -> bool {
        let (principal, otra) = (p.principal, p.otra);
        if Self::conviene_cambiar(p, m, razon_minima) {
            if sola(otra) {
                p.principal = otra;
                p.otra = contraria(otra);
            }
            true
        } else if !sola(otra) {
            if sola(principal) {
                p.otra = contraria(principal);
            }
            true
        } else {
            false
        }
    }

    /// Elige qué dos combinaciones se van a probar contra qué principal.
    fn preparar_exploracion(&mut self, p: &Puesta, principal: i32) {
        self.paso = 0;
        match p.principal {
            LNA2 => self.rssi_lna2 = principal,
            LNA1 => self.rssi_lna1 = principal,
            _ => {}
        }
        let elegidas = match (p.principal, p.otra) {
            (LNA2, MENOS) => (MENOS, MAS, LNA1),
            (LNA1, MENOS) => (MENOS, MAS, LNA2),
            (LNA1, LNA2) => (LNA2, MENOS, MAS),
            (LNA2, LNA1) => (LNA1, MENOS, MAS),
            (LNA2, MAS) => (MAS, MENOS, LNA1),
            (LNA1, MAS) => (MAS, MENOS, LNA2),
            _ => return,
        };
        (self.base, self.primera, self.segunda) = elegidas;
    }

    /// Un paso de la exploración rápida.
    fn paso_rapido(&mut self, p: &mut Puesta, m: Medido, estricta: i32) {
        match self.paso {
            0 => (p.principal, p.otra) = (self.base, self.primera),
            1 => {
                (p.principal, p.otra) = (self.base, self.segunda);
                self.rssi_de_primera = m.otra;
                self.gana_primera = self.gana(m, estricta);
            }
            2 => {
                (self.otra_sirve, self.por_empezar, self.explorando) = (false, false, false);
                self.rssi_de_segunda = m.otra;
                match self.segunda {
                    LNA1 => self.rssi_lna1 = m.otra,
                    LNA2 => self.rssi_lna2 = m.otra,
                    MAS if self.base == LNA2 => self.rssi_lna2 = m.principal,
                    MAS if self.base == LNA1 => self.rssi_lna1 = m.principal,
                    _ => {}
                }
                p.principal = if self.rssi_lna2 > self.rssi_lna1 + p.cambio { LNA2 } else { LNA1 };
                self.gana_segunda = self.gana(m, estricta);
                self.elegir_otra(p);
            }
            _ => {}
        }
    }

    fn elegir_otra(&self, p: &mut Puesta) {
        let elegida = match (self.gana_primera, self.gana_segunda) {
            (true, true) if self.rssi_de_primera > self.rssi_de_segunda => self.primera,
            (true, true) | (false, true) => self.segunda,
            (true, false) => self.primera,
            (false, false) => self.base,
        };
        p.otra = if sola(elegida) { contraria(p.principal) } else { elegida };
    }

    /// Exploración cuando la otra destaca sin que tocara explorar.
    fn probar(&mut self, p: &mut Puesta, m: Medido) {
        match p.otra {
            LNA2 => {
                (self.rssi_lna2, self.rssi_lna1, self.explorando) = (m.otra, m.principal, true);
                (p.principal, p.otra) = (LNA1, MAS);
            }
            LNA1 => {
                (self.rssi_lna1, self.rssi_lna2, self.explorando) = (m.otra, m.principal, true);
                (p.principal, p.otra) = (LNA2, MAS);
            }
            MAS => {
                (self.rssi_suma, self.explorando) = (m.otra, true);
                p.otra = MENOS;
            }
            _ => {
                (self.rssi_resta, self.explorando) = (m.otra, false);
                let dos = self.rssi_lna2 > self.rssi_lna1 + p.cambio;
                let (principal, rival, segunda) =
                    if dos { (LNA2, self.rssi_lna1, LNA1) } else { (LNA1, self.rssi_lna2, LNA2) };
                p.principal = principal;
                p.otra = if self.rssi_suma > rival && self.rssi_suma > self.rssi_resta {
                    MAS
                } else if self.rssi_resta > rival {
                    MENOS
                } else {
                    segunda
                };
            }
        }
    }

    /// El sesgo de la diversidad rápida del chip para esa pareja.
    fn sesgo(&self, p: &Puesta, razon: i32, razon_minima: i32) -> u8 {
        let pareja = p.principal << 4 | p.otra;
        let mixta = matches!(pareja, 0x10 | 0x13 | 0x20 | 0x23);
        match p.grupo {
            0 => match pareja {
                0x01 | 0x31 => 0x3b,
                0x02 | 0x32 => 0x3d,
                0x03 | 0x30 => 0x01,
                0x10 | 0x13 => 0x07,
                0x12 => 0x02,
                0x20 | 0x23 => 0x06,
                0x21 => 0x00,
                _ => p.sesgo,
            },
            _ if p.principal == p.otra => p.sesgo,
            1 => {
                if mixta && !self.explorando && razon > RAZON {
                    0x3f
                } else {
                    0x01
                }
            }
            2 => {
                if mixta && (self.explorando || razon <= razon_minima) {
                    0x02
                } else {
                    0x01
                }
            }
            _ => match pareja {
                0x02 => 0x39,
                0x10 | 0x13 => 0x02,
                0x12 => 0x3f,
                0x20 | 0x21 | 0x23 => 0x03,
                0x31 => 0x06,
                _ => 0x01,
            },
        }
    }
}

impl Ath9 {
    /// Enciende la combinación por programa si la EEPROM la describe.
    /// `permitida` es falso en las tarjetas cuya placa no la admite.
    pub fn iniciar_diversidad(&mut self, permitida: bool) {
        let v = self.v;
        let activa = permitida && self.eep.combina_lnas(v.es_9285(), v.es_9485() || v.es_9565(), v.es_9565());
        self.diversidad = Diversidad { activa, vueltas: VUELTAS_HECHAS, antena: 1, ..Diversidad::default() };
    }

    fn leer_combinacion(&mut self) -> Puesta {
        let nueva = self.v.es_9003();
        let v = self.r.leer(if nueva { REG_9003 } else { REG_9285 });
        let (cambio, margen, grupo) = if self.v.es_9485() {
            (-1, -9, 2)
        } else if self.v.es_9565() {
            (3, -9, 3)
        } else {
            (-1, -3, 0)
        };
        Puesta {
            principal: ((v & PRINCIPAL) >> 27) as u8,
            otra: ((v & OTRA) >> 25) as u8,
            sesgo: ((v & SESGO) >> 9) as u8,
            cambio,
            margen,
            grupo,
        }
    }

    fn poner_combinacion(&mut self, p: &Puesta) {
        let nueva = self.v.es_9003();
        let reg = if nueva { REG_9003 } else { REG_9285 };
        let quitar = PRINCIPAL | OTRA | SESGO | if nueva { TABLAS } else { 0 };
        let poner = u32::from(p.principal) << 27 | u32::from(p.otra) << 25 | u32::from(p.sesgo) << 9 & SESGO;
        self.r.cambiar(reg, quitar, poner);
    }

    /// Cada trama bien recibida.
    pub fn diversidad_rx(&mut self, r: &Recibida) {
        if !self.diversidad.activa {
            return;
        }
        // La antena de recepción por omisión sigue a la que gana tres veces.
        if r.antena != self.diversidad.antena {
            self.diversidad.seguidas_de_otra += 1;
            if self.diversidad.seguidas_de_otra >= 3 {
                self.diversidad.antena = r.antena;
                self.diversidad.seguidas_de_otra = 0;
                self.r.escribir(DEF_ANTENNA, u32::from(r.antena));
            }
        } else {
            self.diversidad.seguidas_de_otra = 0;
        }

        let principal = i32::from(r.rssi_cadena[0]);
        let otra = i32::from(r.rssi_cadena[1]);
        // El tercer octeto dice qué combinación la oyó y cuál es la principal.
        let cual = r.rssi_cadena[2] as u8;
        let oida = cual >> 4 & 0x3;
        let era_principal = cual >> 2 & 0x3;
        let d = &mut self.diversidad;
        let (razon_minima, estricta) = d.umbrales(otra);
        if principal > 0 && otra > 0 {
            d.cuenta.tramas += 1;
            d.cuenta.principales += i64::from(principal);
            d.cuenta.otras += i64::from(otra);
            if oida != era_principal {
                d.cuenta.por_la_otra += 1;
            }
        }
        let tramas = d.cuenta.tramas;
        let razon = if tramas == 0 { 0 } else { (d.cuenta.por_la_otra * 100 / tramas) as i32 };
        let corta = d.explorando
            && d.otra_sirve
            && (d.desde.is_some_and(|t| t.transcurrido().como_ms() > PLAZO_CORTO_MS)
                || tramas == TRAMAS_CORTAS && razon < razon_minima);
        if (tramas < TRAMAS || r.quedan_en_agregado) && !corta {
            return;
        }
        let media = |suma: i64| if tramas == 0 { 0 } else { (suma / i64::from(tramas)) as i32 };
        let m = Medido { razon, principal: media(d.cuenta.principales), otra: media(d.cuenta.otras), tramas };

        let mut p = self.leer_combinacion();
        let d = &mut self.diversidad;
        d.vueltas += 1;
        if d.vueltas >= VUELTAS {
            d.otra_sirve = m.razon > razon_minima;
            if d.otra_sirve {
                d.preparar_exploracion(&p, m.principal);
            }
            (d.vueltas, d.explorando, d.por_empezar) = (0, true, true);
        }
        let intercambiado = !d.explorando && d.intercambiar(&mut p, m, razon_minima);
        if !intercambiado && (d.explorando || m.otra >= m.principal + p.margen) {
            if !d.por_empezar {
                d.probar(&mut p, m);
            } else if !d.otra_sirve {
                d.por_empezar = false;
                if sola(p.principal) {
                    p.otra = contraria(p.principal);
                }
            } else {
                d.paso_rapido(&mut p, m, estricta);
                d.paso += 1;
            }
        }
        p.sesgo = d.sesgo(&p, m.razon, razon_minima);
        d.cuenta = Cuenta::default();
        d.desde = Some(Instante::ahora());
        self.poner_combinacion(&p);
    }
}
