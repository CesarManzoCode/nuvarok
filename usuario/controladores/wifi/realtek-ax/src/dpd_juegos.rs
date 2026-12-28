//! Predistorsión digital del amplificador (DPK) del 8851B y el 8852C. Es el
//! mismo motor que en los demás, con otras órdenes: la potencia se pide en dBm
//! desde la banda base y la curva queda en uno de cuatro juegos que el propio
//! motor elige.

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, leer, poner_campo, rf_escribir, rf_leer};
use crate::calibracion_8851b::continua_de_un_modo;
use crate::calibracion_8852c;
use crate::chip::Chip;
use crate::iqk_8851b;
use crate::iqk_8852b::Cadena;
use crate::iqk_8852c::{self, RelojAdc};
use crate::sintonia::Sintonia;
use crate::transporte::Bus;

/// Lo que se guarda del motor (por cadena, la B 0x100 más arriba) y de la radio.
const DEL_MOTOR_8851B: [u32; 8] = [0x813c, 0x8124, 0xc0ec, 0xc0e8, 0xc0c4, 0xc0d4, 0xc0d8, 0x12a0];
const DEL_MOTOR_8852C: [u32; 7] = [0x813c, 0x8124, 0x8120, 0xc0c4, 0xc0e8, 0xc0d4, 0xc0d8];
const DE_RADIO_8851B: [u32; 4] = [0xde, 0x8f, 0x05, 0x10005];
const DE_RADIO_8852C: [u32; 7] = [0xdf, 0x5f, 0x8f, 0x97, 0xa3, 0x05, 0x10005];
/// Los registros de los cuatro juegos de curvas.
const JUEGOS: [u32; 4] = [0x8190, 0x8194, 0x8198, 0x81a4];

/// Los límites de la potencia de medida, en dBm.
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

/// El motor puesto en una cadena. `corte` es la revisión del chip.
struct Motor<'a> {
    c: Cadena<'a>,
    corte: u8,
    seis: bool,
    canal: u8,
}

impl Motor<'_> {
    fn es_8852c(&self) -> bool {
        self.c.chip == Chip::R8852c
    }

    fn ordenar(&mut self, orden: Orden) {
        let n = u32::from(self.c.n);
        let ancho = self.es_8852c();
        escribir(self.c.r, 0x8000, (orden as u32) << 8 | (0x19 + n * 0x12));
        let r = &mut *self.c.r;
        espera::hasta(20_000, || campo(r, 0xbff8, 0xff) == 0x55);
        if ancho {
            espera::pausa_us(10);
        } else {
            espera::pausa_us(1);
            espera::hasta(2000, || campo(r, 0x80fc, 0xffff) == 0x8000);
        }
        poner_campo(r, 0x8010, 0xff, 0);
    }

    /// Si la radio la maneja el motor (`true`) o los registros.
    fn radio_del_motor(&mut self, si: bool) {
        let d = 0x5670 + (u32::from(self.c.n) << 13);
        poner_campo(self.c.r, d, 1 << 1, u32::from(si));
    }

    fn informe(&mut self, cual: u32) -> u32 {
        poner_campo(self.c.r, 0x80d4, 0x003f_0000, cual);
        leer(self.c.r, 0x80fc)
    }

    /// El juego de curvas en el que está el motor.
    fn juego(&mut self) -> usize {
        self.c.bb(0x81d4, 0x003f_0000, 0x10);
        let base = u32::from(self.c.n) << 8;
        let n = (campo(self.c.r, 0x81fc + base, 0xe000_0000) as usize).wrapping_sub(1);
        if n < JUEGOS.len() { n } else { 2 }
    }

    /// Cambia la potencia (`dbm`), o solo le pide al motor que la tome.
    fn potencia(&mut self, dbm: Option<u32>) {
        if let Some(dbm) = dbm {
            let dbm = dbm.clamp(DBM_MINIMO, DBM_MAXIMO);
            let d = 0x56cc + (u32::from(self.c.n) << 13);
            poner_campo(self.c.r, d, 0x0ff8_0000, dbm << 2);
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

    /// Mide el lazo de recepción (5 y 6 GHz).
    fn lazo_de_recepcion(&mut self) -> Result<(), Fallo> {
        self.c.bb(0x81a0, 1 << 7, 1);
        poner_campo(self.c.r, 0x8074, 1 << 31, 1);
        self.radio_del_motor(false);
        let ganancia = rf_leer(self.c.r, self.c.chip, self.c.n, 0x00, 0x03e0)?;
        let envio = self.c.leer_rf(0x11)?;
        let tono = campo(self.c.r, 0x81cc + (u32::from(self.c.n) << 8), 0x3000);
        self.c.rf(0x11, 0x3, 0)?;
        self.c.rf(0x11, 0x70, 3)?;
        self.c.rf(0x11, 0x1_f000, 0xd)?;
        self.c.rf(0x00, 0x03e0, 0x1f)?;
        self.c.bb(0x81cc, 0x3f, 0x12);
        self.c.bb(0x81cc, 0x3000, 3);
        self.radio_del_motor(true);
        escribir(self.c.r, 0x802c, 0x0025_0025);
        self.ordenar(Orden::LazoDeRecepcion);
        self.radio_del_motor(false);
        self.c.rf(0x11, TODO_RF, envio)?;
        self.c.rf(0x00, 0x03e0, ganancia)?;
        self.c.bb(0x81cc, 0x3000, tono);
        poner_campo(self.c.r, 0x8074, 1 << 31, 0);
        poner_campo(self.c.r, 0x80d0, 0x0030_0000, 0);
        self.c.bb(0x81dc, 1 << 1, 1);
        self.radio_del_motor(true);
        Ok(())
    }

    /// El punto en el que la señal comprime y si la curva quedó alta o baja:
    /// 2 si cae, 1 si sobra y 0 si está bien.
    fn compresion(&mut self) -> (u32, u8) {
        self.ordenar(Orden::Compresion);
        self.potencia(None);
        let inicial = if self.es_8852c() { 0 } else { 0xf078 };
        self.c.bb(0x81f0, 0x0003_ffff, inicial);
        self.c.bb(0x81f0, 0xf000_0000, 0);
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
        let mut dbm = self.dbm_inicial();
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
                        self.c.bb(0x81a0, 1 << 7, 1);
                        self.c.bb(0x813c, 0xffff_ffff, 0x4000_0002);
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
                let ganancia = rf_leer(self.c.r, self.c.chip, self.c.n, 0x00, 0x03e0)?;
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

    fn dbm_inicial(&self) -> u32 {
        if self.es_8852c() { 15 } else { 17 }
    }

    /// La radio puesta para escucharse.
    fn radio(&mut self) -> Result<(), Fallo> {
        if self.es_8852c() {
            self.c.rf(0x00, TODO_RF, if self.c.cinco { 0x50101 } else { 0x50121 })?;
            self.c.rf(0x10000, 0x000f_0000, 0x5)?;
            if self.c.cinco {
                if self.seis && self.canal >= 161 {
                    self.c.rf(0x97, 0x0f00, 0x8)?;
                }
                self.c.rf(0xa3, 0x000f_0000, 0xd)?;
                self.c.rf(0x5f, 0xf, 0x8)?;
                self.c.rf(0x8c, 0xf, 0)?;
                self.c.rf(0x98, 0xf000, 0x3)?;
            } else {
                self.c.rf(0x83, 0x7, 0x2)?;
                self.c.rf(0x83, 0xf0, 0x4)?;
            }
            self.c.rf(0xdf, 1 << 12, 1)?;
            self.c.rf(0x9e, 1 << 8, 1)?;
            if self.c.ancho == 3 {
                self.c.rf(0x8f, 0x60, 0)?;
            }
            return calibracion_8852c::continua_de_cadena(self.c.r, self.c.n);
        }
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
        Ok(())
    }

    /// El orden del polinomio (0 es 5-3-1, 1 es 5-3-0 y 2 es 5-0-0) y sus
    /// ajustes.
    fn poner_orden(&mut self, orden: u32) {
        let (seleccion, normal, manual) = match orden {
            0 => (2, if self.es_8852c() { 4 } else { 3 }, 1),
            1 => (1, 0, 0),
            _ => (0, 0, 0),
        };
        poner_campo(self.c.r, 0x80a0, 0x3, orden);
        poner_campo(self.c.r, 0x809c, 0x0600, seleccion);
        poner_campo(self.c.r, 0x80a0, 0x1f00, normal);
        poner_campo(self.c.r, 0x8070, 0x7000_0000, manual);
    }

    /// Mide la curva, con el orden que pide el propio motor.
    fn medir_curva(&mut self) {
        let orden = if self.es_8852c() {
            poner_campo(self.c.r, 0x80a0, 1 << 16, 1);
            if campo(self.c.r, 0x80ec, 1 << 8) == 1 {
                2
            } else if campo(self.c.r, 0x80ec, 1 << 9) == 1 {
                1
            } else if campo(self.c.r, 0x80ec, 1 << 10) == 1 {
                0
            } else if self.c.ancho == 3 {
                0
            } else if self.c.ancho == 0 {
                2
            } else {
                1
            }
        } else if campo(self.c.r, 0x80dc, 1 << 0) == 1 {
            2
        } else if campo(self.c.r, 0x80dc, 1 << 1) == 1 {
            1
        } else {
            0
        };
        self.poner_orden(orden);
        poner_campo(self.c.r, 0x809c, 1 << 8, 0);
        espera::pausa_ms(1);
        self.ordenar(Orden::Medir);
        if !self.es_8852c() {
            return;
        }
        // Si la sincronización desbordó se repite, y al final con el orden
        // más simple.
        self.informe(0);
        let mut desbordo = self.informe(0xf) & (1 << 30) != 0;
        for _ in 0..5 {
            if !desbordo {
                return;
            }
            self.ordenar(Orden::Medir);
            desbordo = self.informe(0xf) & (1 << 30) != 0;
        }
        if desbordo {
            self.poner_orden(2);
            self.ordenar(Orden::Medir);
        }
    }

    /// Arma la curva. Contesta el juego en el que quedó y la temperatura con la
    /// que se armó.
    fn calibrar(&mut self) -> Result<Option<(usize, u32)>, Fallo> {
        self.radio_del_motor(false);
        self.c.rf(0x05, 0x1, 0)?;
        self.c.rf(0x10005, TODO_RF, 0x03ffd)?;
        self.radio()?;

        escribir(self.c.r, 0x8008, 0x0000_0080);
        escribir(self.c.r, 0x8088, 0x807f_030a);

        let modo = self.c.leer_rf(0x00)?;
        poner_campo(self.c.r, 0x8078, 0x000f_ffff, modo);
        let tabla = if self.es_8852c() && self.corte != 0 { 0x0c } else { 0x01 };
        self.c.bb(0x81bc, 0x0000_3f00, tabla);
        self.radio_del_motor(true);
        if self.es_8852c() {
            self.c.bb(0x8104, 1 << 8, 0);
        }
        self.ordenar(Orden::Preparar);

        let propio = u32::from(self.c.n) << 13;
        poner_campo(self.c.r, 0x56cc + propio, 1 << 28, 1);
        poner_campo(self.c.r, 0x580c + propio, 1 << 15, 1);
        self.potencia(Some(self.dbm_inicial()));

        let (generador, tono) = match self.c.ancho {
            3 => (3, 0x0180_ff30),
            2 => (0, 0xffe0_fa00),
            1 => (2, 0xff40_09e0),
            _ => (1, 0xf9f0_07d0),
        };
        poner_campo(self.c.r, 0x806c, 0x6, generador);
        escribir(self.c.r, 0x8068, tono);

        if !self.ajustar_ganancias()? {
            return Ok(None);
        }
        self.medir_curva();

        let juego = self.juego();
        let Some(registro) = JUEGOS.get(juego).map(|r| r + (u32::from(self.c.n) << 8)) else {
            return Ok(None);
        };
        let termica = (leer(self.c.r, registro) >> 26) & 0x3f;

        self.c.bb(0x81dc, 1 << 16, 1);
        self.c.bb(0x81dc, 1 << 16, 0);
        let marca = match campo(self.c.r, 0x80a0, 0x3) {
            0 => 0x6,
            1 => 0x2,
            _ => 0x0,
        };
        self.c.bb(0x81bc, 0x0700_0000, marca);
        poner_campo(self.c.r, registro, 0x7f, 0x5b);
        Ok(Some((juego, termica)))
    }
}

/// La banda base y los convertidores puestos para calibrar una cadena.
fn preparar(r: &mut Regs<Bus>, chip: Chip, n: u8) {
    let cadena = u32::from(n);
    let propio = cadena << 13;
    for (bit, v) in [(16, 1), (20, 0), (24, 1), (28, 0)] {
        poner_campo(r, 0x20fc, 1 << (bit + cadena), v);
    }
    escribir(r, 0x5670 + propio, 0xd801_dffd);
    if chip == Chip::R8852c {
        iqk_8852c::reloj_de_envio(r, cadena);
        iqk_8852c::reloj_de_recepcion(r, cadena, RelojAdc::Mhz1920);
    } else {
        iqk_8851b::reloj_de_envio(r);
        iqk_8851b::reloj_de_recepcion(r, true);
        poner_campo(r, 0xc0ec, 0x6000, 0);
        poner_campo(r, 0xc0e8, 1 << 6, 1);
    }
    poner_campo(r, 0x12b8 + propio, 1 << 30, 1);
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
    poner_campo(r, 0x20fc, 1 << (20 + cadena), 1);
    poner_campo(r, 0x20fc, 1 << (28 + cadena), 1);
}

fn devolver(r: &mut Regs<Bus>, n: u8) {
    let cadena = u32::from(n);
    let propio = cadena << 13;
    poner_campo(r, 0x12b8 + propio, 1 << 30, 0);
    for (bit, v) in [(16, 1), (20, 0), (24, 1), (28, 0)] {
        poner_campo(r, 0x20fc, 1 << (bit + cadena), v);
    }
    escribir(r, 0x5670 + propio, 0);
    poner_campo(r, 0x12a0 + propio, 0x000f_f000, 0);
    poner_campo(r, 0x20fc, 1 << (16 + cadena), 0);
    poner_campo(r, 0x20fc, 1 << (24 + cadena), 0);
}

/// Lo que se guardó de una cadena antes de calibrar.
struct Guardado {
    del_motor: [u32; 8],
    de_radio: [u32; 7],
}

/// Las temperaturas con las que se armaron las curvas; nada donde no salió.
fn calibrar_cadenas(
    r: &mut Regs<Bus>,
    chip: Chip,
    s: &Sintonia,
    corte: u8,
    cadenas: u8,
) -> Result<[Option<u32>; 2], Fallo> {
    let mut termica = [None; 2];
    for (n, t) in (0..cadenas).zip(termica.iter_mut()) {
        let agc = if n == 0 { 0x4730 } else { 0x4a9c };
        poner_campo(r, agc, 1 << 31, 0);
        rf_escribir(r, chip, n, 0x10005, 0x1, 0)?;
        preparar(r, chip, n);

        let cadena = Cadena { r: &mut *r, chip, n, cinco: s.cinco, ancho: s.ancho };
        let mut motor = Motor { c: cadena, corte, seis: s.seis, canal: s.central };
        let salio = motor.calibrar();
        motor.radio_del_motor(false);
        let soltada = motor.c.rf(0x00, 0x000f_0000, 0x3);
        // Solo se usa el juego que acaba de salir.
        let juegos = match &salio {
            Ok(Some((juego, _))) => 1 << juego,
            _ => 0,
        };
        motor.c.bb(0x81bc, 0xf000_0000, juegos);
        soltada?;
        *t = salio?.map(|(_, termica)| termica);
    }
    Ok(termica)
}

/// Calibra en el canal puesto. Contesta la temperatura de la curva de cada
/// cadena, o nada donde no salió y queda apagada. No puede haber envíos en
/// curso.
pub fn calibrar(
    r: &mut Regs<Bus>,
    chip: Chip,
    s: &Sintonia,
    lazo: bool,
    corte: u8,
) -> Result<[Option<u32>; 2], Fallo> {
    let ancho = chip == Chip::R8852c;
    let cadenas: u8 = if ancho { 2 } else { 1 };
    // El primer corte del 8852C solo predistorsiona en 2,4 GHz.
    if ancho && corte == 0 && s.cinco {
        for base in [0, 0x100] {
            poner_campo(r, 0x81bc + base, 0xf000_0000, 0);
        }
        return Ok([None; 2]);
    }
    if !ancho {
        // La corrección del filtro por tasa queda como la pide la
        // predistorsión.
        r.poner_campo32(0xd230, 0x0003_ffff, 0x21861);
    }
    let motor: &[u32] = if ancho { &DEL_MOTOR_8852C } else { &DEL_MOTOR_8851B };
    let radio: &[u32] = if ancho { &DE_RADIO_8852C } else { &DE_RADIO_8851B };

    let mut guardado = [Guardado { del_motor: [0; 8], de_radio: [0; 7] }, Guardado { del_motor: [0; 8], de_radio: [0; 7] }];
    for (n, g) in (0..cadenas).zip(guardado.iter_mut()) {
        for (v, &d) in g.del_motor.iter_mut().zip(motor) {
            *v = leer(r, d + (u32::from(n) << 8));
        }
        for (v, &dir) in g.de_radio.iter_mut().zip(radio) {
            *v = rf_leer(r, chip, n, dir, TODO_RF)?;
        }
        if lazo {
            poner_campo(r, 0x5818 + (u32::from(n) << 13), 1 << 30, 1);
        }
    }
    if !ancho {
        poner_campo(r, 0x581c, 1 << 20, 0);
    }

    let salio = calibrar_cadenas(r, chip, s, corte, cadenas);

    for (n, g) in (0..cadenas).zip(&guardado) {
        let propio = u32::from(n) << 13;
        let cadena = Cadena { r: &mut *r, chip, n, cinco: s.cinco, ancho: s.ancho };
        let mut m = Motor { c: cadena, corte, seis: s.seis, canal: s.central };
        m.ordenar(Orden::Restaurar);
        m.radio_del_motor(false);
        poner_campo(r, 0x56cc + propio, 1 << 28, 0);
        poner_campo(r, 0x580c + propio, 1 << 15, 0);
        for (&v, &d) in g.del_motor.iter().zip(motor) {
            escribir(r, d + (u32::from(n) << 8), v);
        }
        for (&v, &dir) in g.de_radio.iter().zip(radio) {
            rf_escribir(r, chip, n, dir, TODO_RF, v)?;
        }
        devolver(r, n);
        poner_campo(r, if n == 0 { 0x4730 } else { 0x4a9c }, 1 << 31, 1);
        if lazo {
            poner_campo(r, 0x5818 + propio, 1 << 30, 0);
        }
    }
    if !ancho {
        poner_campo(r, 0x581c, 1 << 20, 1);
    }
    escribir(r, 0x8008, 0);
    escribir(r, 0x8088, 0x8000_0000);
    poner_campo(r, 0x80f4, 1 << 18, 1);
    // La medida puede haber dejado pendiente la continua de recepción.
    if ancho && rf_leer(r, chip, 0, 0x95, 0x8)? == 1 {
        calibracion_8852c::continua_de_recepcion(r)?;
    }

    let termica = salio?;
    r.comprobar("calibrar la predistorsión del amplificador")?;
    Ok(termica)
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
