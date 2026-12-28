//! Predistorsión digital del amplificador (DPK) del 8851B (tiene una sola
//! cadena). Es el mismo motor que en los demás, con otras órdenes: la potencia se
//! pide en dBm desde la banda base y la curva queda en uno de cuatro juegos que
//! el propio motor elige.

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, leer, poner_campo, rf_escribir, rf_leer};
use crate::calibracion_8851b::continua_de_un_modo;
use crate::chip::Chip;
use crate::iqk_8851b::{reloj_de_envio, reloj_de_recepcion};
use crate::iqk_8852b::Cadena;
use crate::sintonia::Sintonia;
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8851b;

const DEL_MOTOR: [u32; 8] = [0x813c, 0x8124, 0xc0ec, 0xc0e8, 0xc0c4, 0xc0d4, 0xc0d8, 0x12a0];
const DE_RADIO: [u32; 4] = [0xde, 0x8f, 0x05, 0x10005];
/// Los registros de los cuatro juegos de curvas.
const JUEGOS: [u32; 4] = [0x8190, 0x8194, 0x8198, 0x81a4];

/// La potencia con la que se empieza y sus límites, en dBm.
const DBM_INICIAL: u32 = 17;
const DBM_MINIMO: u32 = 7;
const DBM_MAXIMO: u32 = 24;

#[derive(Clone, Copy)]
enum Orden {
    LazoDeRecepcion = 0x06,
    Preparar = 0x28,
    PotenciaDeEnvio = 0x29,
    GananciaDeRecepcion = 0x2a,
    Sincronizar = 0x2b,
    Compresion = 0x2c,
    Medir = 0x2d,
    Restaurar = 0x31,
}

struct Motor<'a> {
    c: Cadena<'a>,
}

impl Motor<'_> {
    fn ordenar(&mut self, orden: Orden) {
        escribir(self.c.r, 0x8000, (orden as u32) << 8 | 0x19);
        let r = &mut *self.c.r;
        espera::hasta(20_000, || campo(r, 0xbff8, 0xff) == 0x55);
        espera::pausa_us(1);
        espera::hasta(2000, || campo(r, 0x80fc, 0xffff) == 0x8000);
        poner_campo(r, 0x8010, 0xff, 0);
    }

    /// Si la radio la maneja el motor (`true`) o los registros.
    fn radio_del_motor(&mut self, si: bool) {
        poner_campo(self.c.r, 0x5670, 1 << 1, u32::from(si));
    }

    fn informe(&mut self, cual: u32) -> u32 {
        poner_campo(self.c.r, 0x80d4, 0x003f_0000, cual);
        leer(self.c.r, 0x80fc)
    }

    /// El juego de curvas en el que está el motor.
    fn juego(&mut self) -> usize {
        poner_campo(self.c.r, 0x81d4, 0x003f_0000, 0x10);
        let n = (campo(self.c.r, 0x81fc, 0xe000_0000) as usize).wrapping_sub(1);
        if n < JUEGOS.len() { n } else { 2 }
    }

    /// Cambia la potencia (`dbm`), o solo le pide al motor que la tome.
    fn potencia(&mut self, dbm: Option<u32>) {
        if let Some(dbm) = dbm {
            let dbm = dbm.clamp(DBM_MINIMO, DBM_MAXIMO);
            poner_campo(self.c.r, 0x56cc, 0x0ff8_0000, dbm << 2);
        }
        self.ordenar(Orden::PotenciaDeEnvio);
        self.juego();
    }

    fn sincronizacion_mala(&mut self) -> bool {
        let correlacion = (self.informe(0) >> 8) & 0xff;
        let continua = self.informe(0x9);
        let magnitud = |v: u32| (((v & 0xfff) as i32) << 20 >> 20).unsigned_abs();
        magnitud(continua >> 16) > 200 || magnitud(continua) > 200 || correlacion < 170
    }

    fn ganancia_digital(&mut self) -> u32 {
        (self.informe(0) >> 16) & 0xfff
    }

    /// Mide el lazo de recepción (5 GHz).
    fn lazo_de_recepcion(&mut self) -> Result<(), Fallo> {
        poner_campo(self.c.r, 0x81a0, 1 << 7, 1);
        poner_campo(self.c.r, 0x8074, 1 << 31, 1);
        self.radio_del_motor(false);
        let ganancia = rf_leer(self.c.r, CHIP, 0, 0x00, 0x03e0)?;
        let envio = self.c.leer_rf(0x11)?;
        let tono = campo(self.c.r, 0x81cc, 0x3000);
        self.c.rf(0x11, 0x3, 0)?;
        self.c.rf(0x11, 0x70, 3)?;
        self.c.rf(0x11, 0x1_f000, 0xd)?;
        self.c.rf(0x00, 0x03e0, 0x1f)?;
        poner_campo(self.c.r, 0x81cc, 0x3f, 0x12);
        poner_campo(self.c.r, 0x81cc, 0x3000, 3);
        self.radio_del_motor(true);
        escribir(self.c.r, 0x802c, 0x0025_0025);
        self.ordenar(Orden::LazoDeRecepcion);
        self.radio_del_motor(false);
        self.c.rf(0x11, TODO_RF, envio)?;
        self.c.rf(0x00, 0x03e0, ganancia)?;
        poner_campo(self.c.r, 0x81cc, 0x3000, tono);
        poner_campo(self.c.r, 0x8074, 1 << 31, 0);
        poner_campo(self.c.r, 0x80d0, 0x0030_0000, 0);
        poner_campo(self.c.r, 0x81dc, 1 << 1, 1);
        self.radio_del_motor(true);
        Ok(())
    }

    /// El punto en el que la señal comprime y si la curva quedó alta o baja:
    /// 2 si cae, 1 si sobra y 0 si está bien.
    fn compresion(&mut self) -> (u32, u8) {
        self.ordenar(Orden::Compresion);
        self.potencia(None);
        poner_campo(self.c.r, 0x81f0, 0x0003_ffff, 0xf078);
        poner_campo(self.c.r, 0x81f0, 0xf000_0000, 0);
        poner_campo(self.c.r, 0x80d4, 0x003f_0000, 0x6);
        poner_campo(self.c.r, 0x80bc, 1 << 14, 1);
        let indice = (leer(self.c.r, 0x80fc) >> 4) & 0xf;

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
        let curva = if primero < ultimo {
            2
        } else if primero >= ultimo.saturating_mul(8) / 5 {
            1
        } else {
            0
        };
        (indice, curva)
    }

    /// Ajusta potencia y ganancia hasta el punto de compresión. Contesta falso si
    /// el motor no logró escucharse.
    fn ajustar_ganancias(&mut self) -> Result<bool, Fallo> {
        let mut dbm = DBM_INICIAL;
        let mut vueltas = 0;
        let mut sincronizar = true;
        for _ in 0..200 {
            if vueltas >= 6 {
                break;
            }
            if sincronizar {
                self.radio_del_motor(false);
                let modo = self.c.leer_rf(0x00)?;
                poner_campo(self.c.r, 0x8078, 0x000f_ffff, modo);
                self.radio_del_motor(true);
                self.ordenar(Orden::GananciaDeRecepcion);
                if self.sincronizacion_mala() {
                    return Ok(false);
                }
                if !(0x556..=0x5fc).contains(&self.ganancia_digital()) {
                    self.ordenar(Orden::Sincronizar);
                    self.ganancia_digital();
                }
                if vueltas == 0 {
                    if self.c.cinco {
                        self.lazo_de_recepcion()?;
                    } else {
                        poner_campo(self.c.r, 0x81a0, 1 << 7, 1);
                        escribir(self.c.r, 0x813c, 0x4000_0002);
                    }
                }
                sincronizar = false;
                continue;
            }
            let (indice, curva) = self.compresion();
            let nueva = if curva == 2 && indice > 0 {
                (dbm < DBM_MAXIMO).then(|| (dbm + 2).min(DBM_MAXIMO))
            } else if (indice == 0 && curva == 1) || indice >= 7 {
                (dbm > DBM_MINIMO).then(|| dbm.saturating_sub(3).max(DBM_MINIMO))
            } else if indice == 0 {
                (dbm < DBM_MAXIMO).then(|| (dbm + 2).min(DBM_MAXIMO))
            } else {
                // Sobra ganancia en la recepción: se la sube lo que comprimió.
                self.radio_del_motor(false);
                let ganancia = rf_leer(self.c.r, CHIP, 0, 0x00, 0x03e0)?;
                self.c.rf(0x00, 0x03e0, (ganancia + indice).min(0x1f))?;
                self.radio_del_motor(true);
                break;
            };
            let Some(nueva) = nueva else { break };
            dbm = nueva;
            self.potencia(Some(dbm));
            vueltas += 1;
            sincronizar = true;
        }
        Ok(true)
    }

    /// Arma la curva. Contesta el juego en el que quedó y la temperatura con la
    /// que se armó.
    fn calibrar(&mut self) -> Result<Option<(usize, u32)>, Fallo> {
        self.radio_del_motor(false);
        self.c.rf(0x05, 0x1, 0)?;
        self.c.rf(0x10005, TODO_RF, 0x03ffd)?;

        // La radio puesta para escucharse.
        self.c.rf(0x00, TODO_RF, 0x50521)?;
        self.c.rf(0x10000, 0x000f_0000, 0x5)?;
        if self.c.cinco {
            self.c.rf(0x8c, 0xe000, 0x3)?;
        } else {
            self.c.rf(0x83, 0x7, 0)?;
            self.c.rf(0x83, 0xf0, 0x7)?;
        }
        self.c.rf(0xde, 1 << 2, 1)?;
        self.c.rf(0x1a, 0x7000, u32::from(self.c.ancho) + 1)?;
        self.c.rf(0x1a, 0x0c00, 0)?;
        self.c.rf(0x8f, 0x60, 0)?;
        continua_de_un_modo(self.c.r, 0x5)?;

        escribir(self.c.r, 0x8008, 0x0000_0080);
        escribir(self.c.r, 0x8088, 0x807f_030a);

        let modo = self.c.leer_rf(0x00)?;
        poner_campo(self.c.r, 0x8078, 0x000f_ffff, modo);
        poner_campo(self.c.r, 0x81bc, 0x0000_3f00, 0x01);
        self.radio_del_motor(true);
        self.ordenar(Orden::Preparar);

        poner_campo(self.c.r, 0x56cc, 1 << 28, 1);
        poner_campo(self.c.r, 0x580c, 1 << 15, 1);
        self.potencia(Some(DBM_INICIAL));

        let (generador, tono) = match self.c.ancho {
            2 => (0, 0xffe0_fa00),
            1 => (2, 0xff40_09e0),
            _ => (1, 0xf9f0_07d0),
        };
        poner_campo(self.c.r, 0x806c, 0x6, generador);
        escribir(self.c.r, 0x8068, tono);

        if !self.ajustar_ganancias()? {
            return Ok(None);
        }

        // El orden del polinomio lo pide el propio motor.
        let (orden, seleccion, normal, manual) = if campo(self.c.r, 0x80dc, 1 << 0) == 1 {
            (2, 0, 0, 0)
        } else if campo(self.c.r, 0x80dc, 1 << 1) == 1 {
            (1, 1, 0, 0)
        } else {
            (0, 2, 3, 1)
        };
        poner_campo(self.c.r, 0x80a0, 0x3, orden);
        poner_campo(self.c.r, 0x809c, 0x0600, seleccion);
        poner_campo(self.c.r, 0x80a0, 0x1f00, normal);
        poner_campo(self.c.r, 0x8070, 0x7000_0000, manual);
        poner_campo(self.c.r, 0x809c, 1 << 8, 0);
        espera::pausa_ms(1);
        self.ordenar(Orden::Medir);

        let juego = self.juego();
        let Some(&registro) = JUEGOS.get(juego) else { return Ok(None) };
        let termica = (leer(self.c.r, registro) >> 26) & 0x3f;

        poner_campo(self.c.r, 0x81dc, 1 << 16, 1);
        poner_campo(self.c.r, 0x81dc, 1 << 16, 0);
        let marca = match campo(self.c.r, 0x80a0, 0x3) {
            0 => 0x6,
            1 => 0x2,
            _ => 0x0,
        };
        poner_campo(self.c.r, 0x81bc, 0x0700_0000, marca);
        poner_campo(self.c.r, registro, 0x7f, 0x5b);
        Ok(Some((juego, termica)))
    }
}

/// La banda base y los convertidores puestos para calibrar.
fn preparar(r: &mut Regs<Bus>) {
    for (bit, v) in [(16, 1), (20, 0), (24, 1), (28, 0)] {
        poner_campo(r, 0x20fc, 1 << bit, v);
    }
    escribir(r, 0x5670, 0xd801_dffd);
    reloj_de_envio(r);
    reloj_de_recepcion(r, true);
    poner_campo(r, 0xc0ec, 0x6000, 0);
    poner_campo(r, 0xc0e8, 1 << 6, 1);
    poner_campo(r, 0x12b8, 1 << 30, 1);
    espera::pausa_us(1);
    for (dir, mascara, valor, pausa) in [
        (0x030c, 0xff00_0000, 0x1f, 10),
        (0x030c, 0xff00_0000, 0x13, 2),
        (0x032c, 0xffff_0000, 0x0001, 2),
        (0x032c, 0xffff_0000, 0x0041, 10),
    ] {
        poner_campo(r, dir, mascara, valor);
        espera::pausa_us(pausa);
    }
    poner_campo(r, 0x20fc, 1 << 20, 1);
    poner_campo(r, 0x20fc, 1 << 28, 1);
}

fn devolver(r: &mut Regs<Bus>) {
    poner_campo(r, 0x12b8, 1 << 30, 0);
    for (bit, v) in [(16, 1), (20, 0), (24, 1), (28, 0)] {
        poner_campo(r, 0x20fc, 1 << bit, v);
    }
    escribir(r, 0x5670, 0);
    poner_campo(r, 0x12a0, 0x000f_f000, 0);
    poner_campo(r, 0x20fc, 1 << 16, 0);
    poner_campo(r, 0x20fc, 1 << 24, 0);
}

/// Calibra en el canal puesto. Contesta la temperatura con la que se armó la
/// curva, o nada si no salió y queda apagada. No puede haber envíos en curso.
pub fn calibrar(r: &mut Regs<Bus>, s: &Sintonia, lazo: bool) -> Result<Option<u32>, Fallo> {
    // La corrección del filtro por tasa queda como la pide la predistorsión.
    r.poner_campo32(0xd230, 0x0003_ffff, 0x21861);

    let del_motor = DEL_MOTOR.map(|d| leer(r, d));
    let mut de_radio = [0; DE_RADIO.len()];
    for (v, dir) in de_radio.iter_mut().zip(DE_RADIO) {
        *v = rf_leer(r, CHIP, 0, dir, TODO_RF)?;
    }
    if lazo {
        poner_campo(r, 0x5818, 1 << 30, 1);
    }
    poner_campo(r, 0x581c, 1 << 20, 0);
    poner_campo(r, 0x4730, 1 << 31, 0);
    rf_escribir(r, CHIP, 0, 0x10005, 0x1, 0)?;
    preparar(r);

    let mut motor = Motor { c: Cadena { r: &mut *r, chip: CHIP, n: 0, cinco: s.cinco, ancho: s.ancho } };
    let salio = motor.calibrar();
    motor.radio_del_motor(false);
    let soltada = motor.c.rf(0x00, 0x000f_0000, 0x3);

    // Los juegos de curvas que se usan: solo el que acaba de salir.
    let juegos = match &salio {
        Ok(Some((juego, _))) => 1 << juego,
        _ => 0,
    };
    poner_campo(r, 0x81bc, 0xf000_0000, juegos);

    let mut motor = Motor { c: Cadena { r: &mut *r, chip: CHIP, n: 0, cinco: s.cinco, ancho: s.ancho } };
    motor.ordenar(Orden::Restaurar);
    motor.radio_del_motor(false);
    poner_campo(r, 0x56cc, 1 << 28, 0);
    poner_campo(r, 0x580c, 1 << 15, 0);
    for (v, d) in del_motor.into_iter().zip(DEL_MOTOR) {
        escribir(r, d, v);
    }
    for (v, dir) in de_radio.into_iter().zip(DE_RADIO) {
        rf_escribir(r, CHIP, 0, dir, TODO_RF, v)?;
    }
    devolver(r);
    poner_campo(r, 0x4730, 1 << 31, 1);
    poner_campo(r, 0x581c, 1 << 20, 1);
    if lazo {
        poner_campo(r, 0x5818, 1 << 30, 0);
    }
    escribir(r, 0x8008, 0);
    escribir(r, 0x8088, 0x8000_0000);
    poner_campo(r, 0x80f4, 1 << 18, 1);

    soltada?;
    let salio = salio?;
    r.comprobar("calibrar la predistorsión del amplificador")?;
    Ok(salio.map(|(_, termica)| termica))
}

/// Corre la salida de la curva según cuánto cambió la temperatura.
pub fn seguir(r: &mut Regs<Bus>, al_calibrar: u32) -> Result<(), Fallo> {
    let indice = campo(r, 0x1c60, 0x3f);
    poner_campo(r, 0x81d4, 0x003f_0000, 0xf);
    let ahora = campo(r, 0x81fc, 0x3f);
    let cambio = (ahora as i32 - al_calibrar as i32) * 2 / 3;
    if campo(r, 0x80dc, 1 << 31) == 0 && indice != 0 {
        poner_campo(r, 0x81b4, 0x07fc_0000, (0x78 - cambio) as u32 & 0x1ff);
    }
    r.comprobar("seguir la predistorsión con la temperatura")
}
