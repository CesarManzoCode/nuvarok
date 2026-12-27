//! La fuga del oscilador local: para cada atenuación de envío se busca el par
//! de corrección (I, Q) que la hace mínima, midiéndola por el lazo interno. Las
//! calibraciones se guardan y caducan.

use alloc::vec::Vec;

use controlador::{Fallo, espera};

use crate::d11::{CANAL_EXT, D11};
use crate::sprom::placa_con;

use super::{
    ANALOGOVER, ANALOGOVERVAL, Atenuacion, CLASSCTL, CRS0, DACCTL, FisicaG, LO_CTL, LO_LEAKAGE, LO_MASK, PGACTL,
    PHY_RADIO, RFOVER, RFOVERVAL, SYNCCTL,
};

/// Segundos que vale una calibración y la medida de la polarización de envío.
const VIDA: u32 = 28;
const VIDA_DE_LA_POLARIZACION: u32 = 176;

/// Las direcciones en que se prueba a mover el par (I, Q).
const PASOS: [(i8, i8); 8] = [(1, 1), (1, 0), (1, -1), (0, -1), (-1, -1), (-1, 0), (-1, 1), (0, 1)];

#[derive(Clone, Copy, PartialEq, Eq)]
struct Par {
    i: i8,
    q: i8,
}

struct Calibracion {
    atenuacion: Atenuacion,
    par: Par,
    cuando: u32,
}

pub(super) struct Oscilador {
    calibraciones: Vec<Calibracion>,
    /// Polarización y magnitud del mezclador de envío, y cuándo se midieron.
    polarizacion: u8,
    magnitud: u8,
    medida_en: Option<u32>,
    /// La ganancia del lazo y la del conmutador (ver `ganancia_del_lazo`).
    pub ganancia_lazo: i16,
    pub ganancia_conmutador: i16,
    pga: u16,
    lna: u16,
    lna_carga: bool,
}

impl Oscilador {
    pub fn nuevo() -> Oscilador {
        Oscilador {
            calibraciones: Vec::new(),
            polarizacion: 0xFF,
            magnitud: 0,
            medida_en: None,
            ganancia_lazo: 0,
            ganancia_conmutador: 0,
            pga: 0,
            lna: 0,
            lna_carga: false,
        }
    }

    /// (polarización, magnitud), cero mientras no se hayan medido.
    pub fn sesgo(&self) -> (u16, u16) {
        let p = if self.polarizacion == 0xFF { 0 } else { self.polarizacion };
        (u16::from(p), u16::from(self.magnitud))
    }
}

/// Lo que se cambia para medir y se devuelve después.
struct Guardado {
    canal: u8,
    reg_3f4: u16,
    reg_3e2: u16,
    radio_43: u16,
    radio_7a: u16,
    radio_52: u16,
    /// PGACTL, CCK 0x2A, sincronismo y conversor de envío.
    fisica: [u16; 4],
    /// Las sobreescrituras, desde la revisión 2.
    altos: [u16; 7],
}

const ALTOS: [u16; 7] = [ANALOGOVER, ANALOGOVERVAL, CLASSCTL, RFOVER, RFOVERVAL, 0x003E, CRS0];

fn escribir_par(d: &D11, p: Par) {
    d.pon_fis(LO_CTL, u16::from(p.q as u8) | u16::from(p.i as u8) << 8);
}

impl FisicaG {
    /// La fuga que queda con la configuración de recepción dada.
    fn fuga(&self, d: &D11, lna: u16, pga: u16) -> u16 {
        if self.gmode {
            let mut v = 0x0010 | (pga << 8 & 0x0F00) | (lna << 12 & 0x7000);
            v |= self.oscilador.ganancia_conmutador as u16 & 0x00E3;
            if self.con(placa_con::LNA_EXTERNO) && self.rev > 6 {
                v |= 0x8000;
            }
            d.pon_fis(PGACTL, 0xE300);
            d.pon_fis(RFOVERVAL, v);
            espera::pausa_us(10);
            d.pon_fis(RFOVERVAL, v | 0x0002);
            espera::pausa_us(10);
            d.pon_fis(RFOVERVAL, v | 0x0003);
            espera::pausa_us(10);
            d.pon_fis(PGACTL, 0xF300);
        } else {
            let mut v = pga | 0xEFA0;
            d.pon_fis(PGACTL, v);
            espera::pausa_us(10);
            v |= 0x0040;
            d.pon_fis(PGACTL, v);
            espera::pausa_us(10);
            d.pon_fis(PGACTL, v | 0x1000);
        }
        espera::pausa_us(21);
        d.fis(LO_LEAKAGE)
    }

    /// Qué registro de la radio enciende el mezclador de envío, con qué valor y
    /// cuánta ganancia agrega.
    fn mezclador(&self) -> (u16, u16, i32) {
        if self.rev >= 2 && self.radio_rev == 8 { (0x0043, 0x0010, 2) } else { (0x0052, 0x0030, 5) }
    }

    /// Mide la polarización y la magnitud del mezclador que dejan menos fuga.
    fn medir_polarizacion(&mut self, d: &D11) {
        let (mut potencia, mut conmutador, mut pga) = (6u16, 2i16, 0u16);
        if self.hay_lazo() {
            conmutador = 0;
            let lazo = i32::from(self.oscilador.ganancia_lazo) / 2;
            if lazo > 10 {
                potencia = 0;
                pga = ((10 - lazo).unsigned_abs() / 6).min(15) as u16;
            } else {
                let mut tope = if self.rev >= 2 && self.radio_rev == 8 { 0x3C } else { 0x24 };
                let mut t = if 10 - lazo < tope { 10 - lazo } else { lazo };
                t += if t < 0 { 6 } else { 3 };
                tope /= 4;
                t /= 4;
                potencia = t.min(tope) as u16;
            }
        }
        self.oscilador.ganancia_conmutador = conmutador;
        d.rad_ms(0x0043, 0xFFF0, potencia & 0x000F);
        self.atenuar_banda_base(d, 2);
        let (reg, valor, _) = self.mezclador();
        d.rad_y(reg, !valor);
        if self.magnifica_envio() {
            let mut menor = 0xFFFFu16;
            for magnitud in [0x70u8, 0x40] {
                d.rad_ms(0x0052, 0xFF0F, u16::from(magnitud));
                for sesgo in [0x09u8, 0x08, 0x0A, 0x01, 0x00, 0x02, 0x05, 0x04, 0x06] {
                    d.rad_ms(0x0052, 0xFFF0, u16::from(sesgo));
                    let f = self.fuga(d, 0, pga);
                    if f < menor {
                        self.oscilador.polarizacion = sesgo;
                        self.oscilador.magnitud = magnitud;
                        menor = f;
                    }
                    if self.oscilador.polarizacion == 0 {
                        break;
                    }
                }
                let (p, m) = self.oscilador.sesgo();
                d.pon_rad(0x0052, (d.rad(0x0052) & 0xFF00) | p | m);
            }
        } else {
            self.oscilador.polarizacion = 0;
            self.oscilador.magnitud = 0;
            d.rad_y(0x0052, 0xFFF0);
        }
        self.oscilador.medida_en = Some(self.segundos);
    }

    /// Reparte la ganancia de recepción pedida entre las etapas.
    fn repartir_ganancia(&mut self, d: &D11, maxima: i32) {
        let maxima = maxima.max(0);
        if self.hay_lazo() {
            let propia = i32::from(self.oscilador.ganancia_conmutador) / 2;
            let mut v = if maxima >= propia { maxima - propia } else { propia };
            self.oscilador.lna_carga = v >= 9;
            if v >= 9 {
                v -= 8;
            }
            let mut pga = (v.clamp(0, 0x2D) / 3) as u16;
            self.oscilador.lna = 0;
            if pga >= 5 {
                pga -= 5;
                self.oscilador.lna = 2;
            }
            self.oscilador.pga = pga;
        } else {
            self.oscilador.lna = 0;
            self.oscilador.ganancia_conmutador = 0x20;
            let (carga, pga) = match maxima {
                0x14.. => (true, 2),
                0x12.. => (true, 1),
                0x0F.. => (true, 0),
                _ => (false, 0),
            };
            self.oscilador.lna_carga = carga;
            self.oscilador.pga = pga;
        }
        d.rad_ms(0x007A, !0x0008, if self.oscilador.lna_carga { 0x0008 } else { 0 });
    }

    fn preparar_medida(&mut self, d: &D11) -> Guardado {
        let canal = self.canal;
        let mut altos = [0u16; 7];
        if self.rev >= 2 {
            for (s, r) in altos.iter_mut().zip(ALTOS) {
                *s = d.fis(r);
            }
            d.fis_y(CLASSCTL, 0xFFFC);
            d.fis_y(CRS0, 0x7FFF);
            d.fis_o(ANALOGOVER, 0x0003);
            d.fis_y(ANALOGOVERVAL, 0xFFFC);
            d.pon_fis(RFOVER, if self.rev >= 7 && self.con(placa_con::LNA_EXTERNO) { 0x0933 } else { 0x0133 });
            d.pon_fis(0x003E, 0);
        }
        let g = Guardado {
            canal,
            reg_3f4: d.r16(CANAL_EXT),
            reg_3e2: d.r16(PHY_RADIO),
            radio_43: d.rad(0x0043),
            radio_7a: d.rad(0x007A),
            radio_52: d.rad(0x0052) & 0x00F0,
            fisica: [d.fis(PGACTL), d.fis(0x002A), d.fis(SYNCCTL), d.fis(DACCTL)],
            altos,
        };
        d.ms16(PHY_RADIO, !0, 0x8000);
        d.w16(CANAL_EXT, d.r16(CANAL_EXT) & 0xF000);
        d.pon_fis(LO_MASK, 0x007F);
        d.pon_fis(SYNCCTL, g.fisica[2] & 0xFF7F);
        d.pon_rad(0x007A, g.radio_7a & 0xFFF0);
        d.pon_fis(0x002A, 0x08A3);
        d.pon_fis(0x002B, 0x1003);
        if self.rev >= 2 {
            self.trama_de_prueba(d);
        }
        self.cambiar_canal(d, 6, false);
        let _ = d.rad(0x0051);
        d.pon_fis(0x002F, 0);
        let vieja = self.oscilador.medida_en.is_none_or(|t| self.segundos.wrapping_sub(t) > VIDA_DE_LA_POLARIZACION);
        if vieja {
            self.medir_polarizacion(d);
        }
        d.pon_fis(LO_MASK, if self.rev >= 3 { 0xC078 } else { 0x8078 });
        g
    }

    fn deshacer_medida(&mut self, d: &D11, g: &Guardado) {
        if self.rev >= 2 {
            d.pon_fis(PGACTL, 0xE300);
            let v = self.oscilador.pga << 8;
            d.pon_fis(RFOVERVAL, v | 0x00A0);
            espera::pausa_us(5);
            d.pon_fis(RFOVERVAL, v | 0x00A2);
            espera::pausa_us(2);
            d.pon_fis(RFOVERVAL, v | 0x00A3);
        } else {
            d.pon_fis(PGACTL, self.oscilador.pga | 0xEFA0);
        }
        d.pon_fis(0x002E, if self.rev >= 3 { 0xC078 } else { 0x8078 });
        d.pon_fis(0x002F, if self.rev >= 2 { 0x0202 } else { 0x0101 });
        d.w16(CANAL_EXT, g.reg_3f4);
        for (r, v) in [PGACTL, 0x002A, SYNCCTL, DACCTL].into_iter().zip(g.fisica) {
            d.pon_fis(r, v);
        }
        d.pon_rad(0x0043, g.radio_43);
        d.pon_rad(0x007A, g.radio_7a);
        if !self.magnifica_envio() {
            d.rad_ms(0x0052, 0xFF0F, g.radio_52);
        }
        d.w16(PHY_RADIO, g.reg_3e2);
        if self.rev >= 2 {
            for (r, v) in ALTOS.into_iter().zip(g.altos) {
                d.pon_fis(r, v);
            }
        }
        self.cambiar_canal(d, g.canal, true);
    }

    /// Prueba a los vecinos del mejor par; `estado` recuerda por qué lado vino.
    fn probar_vecinos(&self, d: &D11, b: &mut Busqueda, par: &mut Par) -> bool {
        let (mut desde, mut hasta) = match b.estado {
            0 => (1, 8),
            e if e % 2 == 0 => (e - 1, e + 1),
            e => (e - 2, e + 2),
        };
        if desde < 1 {
            desde += 8;
        }
        if hasta > 8 {
            hasta -= 8;
        }
        let origen = *par;
        let mut i: i32 = desde;
        let mut anterior = Par { i: -100, q: -100 };
        let mut mejoro = false;
        b.estado = i;
        // Como mucho las ocho direcciones.
        for _ in 0..8 {
            let (di, dq) = PASOS[((i - 1) & 7) as usize];
            let prueba = Par {
                i: origen.i.saturating_add(di.saturating_mul(b.salto)),
                q: origen.q.saturating_add(dq.saturating_mul(b.salto)),
            };
            if prueba != anterior && prueba.i.unsigned_abs() <= 16 && prueba.q.unsigned_abs() <= 16 {
                escribir_par(d, prueba);
                let f = self.fuga(d, self.oscilador.lna, self.oscilador.pga);
                if f < b.menor {
                    *par = prueba;
                    mejoro = true;
                    b.menor = f;
                    if b.medidos < 2 && !self.hay_lazo() {
                        break;
                    }
                }
            }
            anterior = prueba;
            if i == hasta {
                break;
            }
            i = if i == 8 { 1 } else { i + 1 };
            b.estado = i;
        }
        mejoro
    }

    fn buscar_par(&mut self, d: &D11, ganancia: &mut i32) -> Par {
        let lazo = self.hay_lazo();
        let mut b = Busqueda { estado: 0, medidos: 0, salto: if lazo { 3 } else { 1 }, menor: 0 };
        let mut mejor = Par { i: 0, q: 0 };
        let mut vuelta = 0;
        let vueltas = if lazo { 4 } else { 1 };
        loop {
            escribir_par(d, mejor);
            let mut f = self.fuga(d, self.oscilador.lna, self.oscilador.pga);
            if f < 0x0258 {
                *ganancia += if f >= 0x012C { 6 } else { 3 };
                f = self.fuga(d, self.oscilador.lna, self.oscilador.pga);
            }
            b.menor = f;
            b.estado = 0;
            loop {
                let mut par = mejor;
                if !self.probar_vecinos(d, &mut b, &mut par) || par == mejor {
                    break;
                }
                mejor = par;
                b.medidos += 1;
                if b.medidos >= 24 {
                    break;
                }
            }
            if lazo {
                if b.menor > 0x1194 {
                    *ganancia -= 6;
                } else if b.menor < 0x05DC {
                    *ganancia += 3;
                }
                if vuelta == 0 {
                    if b.menor <= 0x05DC {
                        b.salto = 1;
                        vuelta += 1;
                    } else {
                        b.salto = 2;
                    }
                } else if vuelta == 2 {
                    b.salto = 1;
                }
            }
            let g = *ganancia;
            self.repartir_ganancia(d, g);
            vuelta += 1;
            if vuelta >= vueltas {
                return mejor;
            }
        }
    }

    fn calibrar(&mut self, d: &D11, a: Atenuacion) -> Result<Par, Fallo> {
        d.detener()?;
        let guardado = self.preparar_medida(d);
        let (reg, valor, ganancia_mezclador) = self.mezclador();
        d.rad_ms(0x0043, 0xFFF0, u16::from(a.rf & 0x0F));
        d.rad_ms(reg, !valor, if a.mezclador { valor } else { 0 });
        let mut ganancia = i32::from(a.rf) * 2 + i32::from(a.bb) / 2;
        if a.mezclador {
            ganancia -= ganancia_mezclador;
        }
        if self.hay_lazo() {
            ganancia += i32::from(self.oscilador.ganancia_lazo);
        }
        self.repartir_ganancia(d, ganancia);
        self.atenuar_banda_base(d, a.bb);
        let par = self.buscar_par(d, &mut ganancia);
        self.deshacer_medida(d, &guardado);
        d.soltar();
        Ok(par)
    }

    fn guardar(&mut self, atenuacion: Atenuacion, par: Par) {
        self.oscilador.calibraciones.retain(|c| c.atenuacion != atenuacion);
        self.oscilador.calibraciones.push(Calibracion { atenuacion, par, cuando: self.segundos });
    }

    /// Pone la corrección que toca a la atenuación vigente.
    pub(super) fn aplicar_oscilador(&mut self, d: &D11) -> Result<(), Fallo> {
        let mut a = self.atenuacion;
        if a.mezclador && !matches!(a.rf, 1..=3) {
            a.rf = 4;
        }
        let guardado = self.oscilador.calibraciones.iter().find(|c| c.atenuacion == a).map(|c| c.par);
        let par = match guardado {
            Some(par) => par,
            None => {
                let par = self.calibrar(d, a)?;
                self.guardar(a, par);
                par
            }
        };
        escribir_par(d, par);
        Ok(())
    }

    /// Suelta las calibraciones caducadas y rehace la vigente.
    pub(super) fn oscilador_al_dia(&mut self, d: &D11) -> Result<(), Fallo> {
        let (ahora, vigente) = (self.segundos, self.atenuacion);
        let mut caduco = false;
        self.oscilador.calibraciones.retain(|c| {
            let vale = ahora.wrapping_sub(c.cuando) <= VIDA;
            caduco |= !vale && c.atenuacion == vigente;
            vale
        });
        if caduco || self.oscilador.calibraciones.is_empty() {
            let par = self.calibrar(d, vigente)?;
            self.guardar(vigente, par);
            escribir_par(d, par);
        }
        Ok(())
    }
}

struct Busqueda {
    estado: i32,
    medidos: u8,
    salto: i8,
    menor: u16,
}
