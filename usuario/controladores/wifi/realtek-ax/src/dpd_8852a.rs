//! Predistorsión digital del amplificador (DPK) del 8852A. Es el primer motor de
//! la familia: la potencia de envío se ajusta en la radio y el resultado se
//! sigue con la temperatura igual que en el 8852B.

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, leer, poner, poner_campo, quitar, rf_escribir, rf_leer};
use crate::chip::Chip;
use crate::dpd::{Seguimiento, temperatura};
use crate::iqk_8852b::Cadena;
use crate::sintonia::Sintonia;
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8852a;
const TODO: u32 = 0xffff_ffff;

const DE_BANDA: [u32; 3] = [0x2344, 0x58f0, 0x78f0];
const DE_RADIO: [u32; 8] = [0xef, 0xde, 0x00, 0x1e, 0x02, 0x85, 0x90, 0x05];
/// Lo que se guarda del motor, por cadena.
const DEL_MOTOR: [u32; 2] = [0x813c, 0x8124];

/// La potencia de envío de la radio con la que se empieza, y sus límites.
const ENVIO_INICIAL: i32 = 0x38;
const ENVIO_MINIMO: i32 = 0x2e;
const ENVIO_MAXIMO: i32 = 0x3f;
const AJUSTES: u32 = 6;

#[derive(Clone, Copy)]
enum Orden {
    LazoDeRecepcion = 0x06,
    Sincronizar = 0x10,
    Medir = 0x11,
    Compresion = 0x13,
}

/// Las placas con amplificador externo en la banda no se predistorsionan.
fn amplificador_externo(rfe: u8, cinco: bool) -> bool {
    matches!(rfe, 11 | 12 | 17 | 18 | 51 | 53) || (cinco && matches!(rfe, 9 | 10 | 15 | 16))
}

struct Motor<'a> {
    c: Cadena<'a>,
}

impl Motor<'_> {
    fn propio(&self, dir: u32) -> u32 {
        dir + (u32::from(self.c.n) << 8)
    }

    fn ordenar(&mut self, orden: Orden) {
        let n = u32::from(self.c.n);
        escribir(self.c.r, 0x8000, (orden as u32) << 8 | (0x19 + (n << 4)));
        poner(self.c.r, 0x80b0, 1 << 28);
        let r = &mut *self.c.r;
        espera::hasta(20_000, || campo(r, 0xbff8, 0xff) == 0x55);
        poner_campo(r, 0x8010, 0xff, 0);
    }

    fn informe(&mut self, cual: u32) -> u32 {
        poner_campo(self.c.r, 0x80d4, 0x003f_0000, cual);
        leer(self.c.r, 0x80fc)
    }

    /// Cómo se escucha la radio a sí misma en cada banda.
    fn radio(&mut self) -> Result<(), Fallo> {
        if self.c.cinco {
            self.c.rf(0x00, 0x000f_ffe0, 0x282e)?;
            self.c.rf(0x63, 0x001c, 0x7)?;
            self.c.rf(0x64, 0x0001_8000, 0x3)?;
            self.c.rf(0x8a, 0x0300, 0x3)?;
        } else {
            self.c.rf(0x00, 0x000f_ffe0, 0x280b)?;
            self.c.rf(0x83, 0x0007, 0)?;
            self.c.rf(0x83, 0x00f0, 0x4)?;
            self.c.rf(0x9f, 0x0018, 0)?;
        }
        self.c.rf(0xde, 1 << 2, 1)?;
        self.c.rf(0x1a, 0x7000, u32::from(self.c.ancho) + 1)?;
        self.c.rf(0x1a, 0x0c00, 0)?;

        // La continua de recepción en esta puesta.
        self.c.rf(0x8f, 0x0c00, 0x3)?;
        self.c.rf(0x94, 0x00fc, 0x3f)?;
        self.c.rf(0x93, 0x0008, 0)?;
        self.c.rf(0x92, 0x0001, 0)?;
        self.c.rf(0x92, 0x0001, 1)?;
        espera::pausa_us(600);
        self.c.rf(0x92, 0x0001, 0)
    }

    fn preparar_motor(&mut self) {
        let n = u32::from(self.c.n);
        escribir(self.c.r, 0x8008, 0x0000_0080);
        escribir(self.c.r, 0x808c, 0x0009_3f3f);
        escribir(self.c.r, 0x8088, 0x807f_030a);
        let d = self.propio(0x8120);
        escribir(self.c.r, d, 0xce00_0a08);
        poner_campo(self.c.r, 0x80b8, 0x7000, 0x2);
        poner_campo(self.c.r, 0x8000, 0x6, n);
        let d = self.propio(0x81ac);
        escribir(self.c.r, d, 0x003f_2e2e);
        let d = self.propio(0x81bc);
        escribir(self.c.r, d, 0x005b_5b5b);
    }

    /// El filtro de envío puesto a mano con la ganancia que tiene la radio.
    fn filtro_de_envio(&mut self, a_mano: bool) -> Result<(), Fallo> {
        self.c.bb(0x8140, 1 << 8, u32::from(a_mano));
        if !a_mano {
            return Ok(());
        }
        let relleno = rf_leer(self.c.r, CHIP, self.c.n, 0x56, 0x03e0)?;
        self.c.bb(0x8144, 0x1f, relleno);
        let banda_base = rf_leer(self.c.r, CHIP, self.c.n, 0x56, 0x1f)?;
        self.c.bb(0x8144, 0x1f00, banda_base);
        self.c.bb(0x81dc, 0x3, 1);
        self.c.bb(0x81dc, 0x3, 0);
        self.c.bb(0x81dc, 1 << 1, 1);
        Ok(())
    }

    fn generador(&mut self) {
        let v = match self.c.ancho {
            2 => 0,
            1 => 2,
            _ => 1,
        };
        poner_campo(self.c.r, 0x806c, 0x6, v);
    }

    /// Verdadero si el motor logró escucharse.
    fn sincronizar(&mut self) -> bool {
        self.generador();
        self.ordenar(Orden::Sincronizar);
        let correlacion = (self.informe(0) >> 8) & 0xff;
        let continua = self.informe(0x9);
        let magnitud = |v: u32| (((v & 0xfff) as i32) << 20 >> 20).unsigned_abs();
        magnitud(continua >> 16) <= 200 && magnitud(continua) <= 200 && correlacion >= 170
    }

    /// Mide el lazo de recepción, que hace falta a 80 MHz.
    fn lazo_de_recepcion(&mut self) -> Result<(), Fallo> {
        let ganancia = rf_leer(self.c.r, CHIP, self.c.n, 0x00, 0x03e0)?;
        poner_campo(self.c.r, 0x030c, 0xff00_0000, 0x0f);
        espera::pausa_us(1);
        poner_campo(self.c.r, 0x030c, 0xff00_0000, 0x03);
        poner_campo(self.c.r, 0x032c, 0xffff_0000, 0xa001);
        espera::pausa_us(1);
        poner_campo(self.c.r, 0x032c, 0xffff_0000, 0xa041);
        poner(self.c.r, 0x8074, 1 << 31);

        self.c.rf(0x00, 0x000f_0000, 0xc)?;
        self.c.rf(0x20, 1 << 5, 1)?;
        self.c.rf(0x80, 0x0003_0000, 0x2)?;
        let canal = self.c.leer_rf(0x18)?;
        self.c.rf(0x1f, TODO_RF, canal)?;
        self.c.rf(0x1e, 0x3f, 0x13)?;
        self.c.rf(0x1e, 1 << 19, 0)?;
        self.c.rf(0x1e, 1 << 19, 1)?;
        espera::pausa_us(70);
        self.c.rf(0x8d, 0x1f00, 0x1f)?;
        let atenuacion = match ganancia {
            0..=0x0a => 0x3,
            0x0b..=0x10 => 0x1,
            _ => 0x0,
        };
        self.c.rf(0x8d, 0x6000, atenuacion)?;
        poner_campo(self.c.r, 0x802c, 0x0fff_0000, 0x11);
        self.ordenar(Orden::LazoDeRecepcion);
        self.c.rf(0x20, 1 << 5, 0)?;
        self.c.rf(0x80, 0x0003_0000, 0)?;
        self.c.rf(0x1e, 1 << 19, 0)?;
        self.c.rf(0x00, 0x000f_0000, 0x5)?;

        quitar(self.c.r, 0x8074, 1 << 31);
        poner_campo(self.c.r, 0x030c, 0xff00_0000, 0x1f);
        espera::pausa_us(1);
        poner_campo(self.c.r, 0x030c, 0xff00_0000, 0x13);
        poner_campo(self.c.r, 0x032c, 0xffff_0000, 0x0001);
        espera::pausa_us(1);
        poner_campo(self.c.r, 0x032c, 0xffff_0000, 0x0041);
        poner_campo(self.c.r, 0x20fc, 0xffff_0000, 0x0303);
        poner_campo(self.c.r, 0x20fc, 0xffff_0000, 0x3333);
        Ok(())
    }

    fn elegir_tabla(&mut self) {
        // La tabla 0 de curvas, con la ganancia 1.
        self.c.bb(0x81ac, 0xff00_0000, 0x90);
    }

    /// El punto en el que la señal comprime.
    fn compresion(&mut self) -> u32 {
        self.elegir_tabla();
        self.ordenar(Orden::Compresion);
        poner_campo(self.c.r, 0x80d4, 0x003f_0000, 0x6);
        poner_campo(self.c.r, 0x80bc, 1 << 14, 1);
        (leer(self.c.r, 0x80fc) >> 4) & 0xf
    }

    /// Verdadero si la curva sobra en su último punto.
    fn sobra(&mut self) -> bool {
        poner_campo(self.c.r, 0x80d4, 0x00ff_0000, 0x06);
        poner_campo(self.c.r, 0x80bc, 1 << 14, 0);
        poner_campo(self.c.r, 0x80c0, 0x00ff_0000, 0x08);
        let mut potencia = |punto: u32| {
            poner_campo(self.c.r, 0x80c0, 0xff00_0000, punto);
            let v = leer(self.c.r, 0x80fc);
            let magnitud = |v: u32| (((v & 0xfff) as i32) << 20 >> 20).unsigned_abs();
            let (i, q) = (magnitud(v >> 16), magnitud(v));
            i * i + q * q
        };
        let primero = potencia(0x00);
        let ultimo = potencia(0x1f);
        primero >= ultimo.saturating_mul(8) / 5
    }

    /// Baja (`cuanto` positivo) o sube la potencia de envío de la radio.
    fn correr_envio(&mut self, cuanto: i32) -> Result<i32, Fallo> {
        let actual = self.c.leer_rf(0x01)? as i32;
        let nueva = (actual - cuanto).clamp(ENVIO_MINIMO, ENVIO_MAXIMO);
        self.c.rf(0x01, TODO_RF, nueva as u32)?;
        Ok(nueva)
    }

    /// Ajusta las ganancias hasta el punto de compresión. Contesta la potencia
    /// de envío con la que quedó, o nada si el motor no logró escucharse.
    fn ajustar_ganancias(&mut self) -> Result<Option<i32>, Fallo> {
        let mut envio = ENVIO_INICIAL;
        let mut vueltas = 0;
        let mut recepcion_al_limite = false;
        let mut sincronizar = true;
        while vueltas < AJUSTES {
            if sincronizar {
                if !self.sincronizar() {
                    return Ok(None);
                }
                let digital = (self.informe(0) >> 16) & 0xfff;
                sincronizar = false;
                if recepcion_al_limite {
                    continue;
                }
                // La ganancia digital dice cuánto mover la de recepción.
                let cambio: i32 = match digital {
                    0x783.. => 6,
                    0x551..=0x782 => 3,
                    0x3c4..=0x550 => 0,
                    0x2aa..=0x3c3 => -3,
                    0x1e3..=0x2a9 => -6,
                    0x156..=0x1e2 => -9,
                    _ => -12,
                };
                let actual = rf_leer(self.c.r, CHIP, self.c.n, 0x00, 0x03e0)? as i32;
                let nueva = actual + cambio;
                recepcion_al_limite = !(0..=0x1f).contains(&nueva);
                self.c.rf(0x00, 0x03e0, nueva.clamp(0, 0x1f) as u32)?;
                if cambio != 0 || vueltas == 0 {
                    if self.c.ancho < 2 {
                        self.c.bb(0x813c, 1 << 2, 1);
                        self.c.bb(0x813c, 1 << 0, 1);
                    } else {
                        self.lazo_de_recepcion()?;
                    }
                }
                sincronizar = !(342..=1922).contains(&digital);
                vueltas += 1;
                continue;
            }
            let indice = self.compresion();
            if (indice == 0 && self.sobra()) || indice > 7 {
                if envio == ENVIO_MINIMO {
                    break;
                }
                envio = self.correr_envio(3)?;
            } else if indice == 0 {
                if envio == ENVIO_MAXIMO {
                    break;
                }
                envio = self.correr_envio(-2)?;
            } else {
                envio = self.correr_envio(indice as i32)?;
                break;
            }
            vueltas += 1;
        }
        Ok(Some(envio))
    }

    /// Arma la curva. Contesta la temperatura con la que se armó, o nada si no
    /// salió y queda apagada.
    fn calibrar(&mut self) -> Result<Option<u32>, Fallo> {
        self.c.rf(0x05, 0x1, 0)?;
        self.c.rf(0x01, TODO_RF, ENVIO_INICIAL as u32)?;
        self.radio()?;
        self.preparar_motor();
        self.filtro_de_envio(true)?;
        let envio = self.ajustar_ganancias()?;
        let termica = temperatura(self.c.r, CHIP, self.c.n)?;

        poner_campo(self.c.r, 0x80a0, 0x3, 0);
        poner_campo(self.c.r, 0x80a0, 0x1f00, 0x3);
        poner_campo(self.c.r, 0x8070, 0xf000_0000, 0x1);
        self.elegir_tabla();
        self.ordenar(Orden::Medir);
        self.c.rf(0x00, 0x000f_0000, 0x3)?;

        // El resultado: la potencia con la que se midió y la salida de la curva.
        self.c.bb(0x8104, 1 << 8, 0);
        let medida = envio.map_or(0x3f, |v| v as u32 & 0x3f);
        self.c.bb(0x81c4, 0x3f00, medida);
        self.c.bb(0x81b4, 0x01ff_0000, 0x78);
        self.c.bb(0x81dc, 1 << 16, 1);
        self.c.bb(0x81dc, 1 << 16, 0);
        let d = self.propio(0x81bc);
        escribir(self.c.r, d, 0x065b_5b5b);
        let d = self.propio(0x81a0);
        escribir(self.c.r, d, 0);
        poner_campo(self.c.r, 0x8070, 1 << 31, 0);
        self.filtro_de_envio(false)?;
        Ok(envio.map(|_| termica))
    }

    fn encender_curva(&mut self, si: bool) {
        self.c.bb(0x81bc, 0xff00_0000, 0x6 | u32::from(si));
    }
}

/// La banda base y los convertidores de las dos cadenas puestos para calibrar.
fn preparar(r: &mut Regs<Bus>) {
    poner_campo(r, 0x20fc, 0xffff_0000, 0x0303);
    poner(r, 0x12b8, 0x4000_0000);
    poner(r, 0x32b8, 0x4000_0000);
    poner_campo(r, 0x030c, 0xff00_0000, 0x13);
    poner_campo(r, 0x032c, 0xffff_0000, 0x0041);
    for (dir, bits) in [
        (0x12b8, 0x1000_0000),
        (0x58c8, 0x0100_0000),
        (0x78c8, 0x0100_0000),
        (0x5864, 0xc000_0000),
        (0x7864, 0xc000_0000),
        (0x2008, 0x01ff_ffff),
        (0x0c1c, 0x0000_0004),
        (0x0700, 0x0800_0000),
        (0x0c70, 0x0000_03ff),
        (0x0c60, 0x0000_0003),
        (0x0c6c, 0x0000_0001),
        (0x58ac, 0x0800_0000),
        (0x78ac, 0x0800_0000),
        (0x0c3c, 0x0000_0200),
        (0x2344, 0x8000_0000),
        (0x4490, 0x8000_0000),
        (0x12a0, 0x0000_7000),
        (0x12a0, 0x0000_8000),
    ] {
        poner(r, dir, bits);
    }
    poner_campo(r, 0x12a0, 0x0007_0000, 0x3);
    poner(r, 0x12a0, 0x0008_0000);
    poner_campo(r, 0x32a0, 0x0007_0000, 0x3);
    poner(r, 0x32a0, 0x0008_0000);
    poner(r, 0x0700, 0x0100_0000);
    poner_campo(r, 0x0700, 0x0600_0000, 0x2);
    poner_campo(r, 0x20fc, 0xffff_0000, 0x3333);
    poner_campo(r, 0x58f0, 0x0008_0000, 0);
    poner_campo(r, 0x78f0, 0x0008_0000, 0);
}

fn devolver(r: &mut Regs<Bus>) {
    poner_campo(r, 0x20fc, 0xffff_0000, 0x0303);
    for (dir, bits) in [
        (0x12b8, 0x4000_0000),
        (0x32b8, 0x4000_0000),
        (0x5864, 0xc000_0000),
        (0x7864, 0xc000_0000),
        (0x2008, 0x01ff_ffff),
        (0x0c1c, 0x0000_0004),
        (0x0700, 0x0800_0000),
    ] {
        quitar(r, dir, bits);
    }
    poner_campo(r, 0x0c70, 0x0000_001f, 0x3);
    poner_campo(r, 0x0c70, 0x0000_03e0, 0x3);
    for (dir, bits) in [
        (0x12a0, 0x000f_f000),
        (0x32a0, 0x000f_f000),
        (0x0700, 0x0700_0000),
        (0x5864, 0x2000_0000),
        (0x7864, 0x2000_0000),
        (0x0c3c, 0x0000_0200),
        (0x20fc, 0xffff_0000),
        (0x58c8, 0x0100_0000),
        (0x78c8, 0x0100_0000),
    ] {
        quitar(r, dir, bits);
    }
}

fn medir_las_dos(r: &mut Regs<Bus>, s: &Sintonia) -> Result<[Option<u32>; 2], Fallo> {
    preparar(r);
    let mut termica = [None; 2];
    for (n, t) in (0u8..).zip(termica.iter_mut()) {
        let c = Cadena { r: &mut *r, chip: CHIP, n, cinco: s.cinco, ancho: s.ancho };
        let mut motor = Motor { c };
        let salio = motor.calibrar();
        motor.encender_curva(matches!(salio, Ok(Some(_))));
        *t = salio?;
    }
    Ok(termica)
}

/// Calibra las dos cadenas en el canal puesto. No puede haber envíos en curso.
pub fn calibrar(r: &mut Regs<Bus>, s: &Sintonia, lazo: bool, rfe: u8, corte: u8) -> Result<Seguimiento, Fallo> {
    if amplificador_externo(rfe, s.cinco) {
        for n in 0..2u32 {
            poner_campo(r, 0x81bc + (n << 8), 0xff00_0000, 0x6);
        }
        return Ok(Seguimiento::Dos { cinco: s.cinco, lazo, termica: [None; 2] });
    }
    let de_banda = DE_BANDA.map(|d| leer(r, d));
    let mut del_motor = [[0; DEL_MOTOR.len()]; 2];
    let mut de_radio = [[0; DE_RADIO.len()]; 2];
    for (n, (motor, radio)) in (0u8..).zip(del_motor.iter_mut().zip(de_radio.iter_mut())) {
        if lazo {
            poner_campo(r, 0x5818 + (u32::from(n) << 13), 1 << 30, 1);
        }
        for (v, d) in motor.iter_mut().zip(DEL_MOTOR) {
            *v = leer(r, d + (u32::from(n) << 8));
        }
        for (v, dir) in radio.iter_mut().zip(DE_RADIO) {
            *v = rf_leer(r, CHIP, n, dir, TODO_RF)?;
        }
    }

    let salio = medir_las_dos(r, s);

    devolver(r);
    for (v, d) in de_banda.into_iter().zip(DE_BANDA) {
        poner_campo(r, d, TODO, v);
    }
    for (n, (motor, radio)) in (0u8..).zip(del_motor.iter().zip(de_radio.iter())) {
        let base = u32::from(n) << 8;
        escribir(r, 0x8008, 0);
        escribir(r, 0x8088, 0x8000_0000);
        escribir(r, 0x8120 + base, 0x1001_0000);
        escribir(r, 0x808c, 0);
        if corte > 1 {
            poner_campo(r, 0x81c8 + base, 1 << 15, 1);
        }
        for (&v, d) in motor.iter().zip(DEL_MOTOR) {
            escribir(r, d + base, v);
        }
        for (&v, dir) in radio.iter().zip(DE_RADIO) {
            rf_escribir(r, CHIP, n, dir, TODO_RF, v)?;
        }
        if lazo {
            poner_campo(r, 0x5818 + (u32::from(n) << 13), 1 << 30, 0);
        }
    }

    let termica = salio?;
    r.comprobar("calibrar la predistorsión del amplificador")?;
    Ok(Seguimiento::Dos { cinco: s.cinco, lazo, termica })
}
