//! Predistorsión digital del amplificador (DPK) del 8852B y el 8852BT. En cada
//! canal y por cadena el motor de la banda base (KIP) envía una señal conocida,
//! la escucha por un lazo interno, busca la ganancia en la que el amplificador
//! empieza a comprimir y arma la curva que lo compensa. Si una medida no sale,
//! esa cadena envía sin predistorsión.
//!
//! Entre un canal y otro la curva se corre con la temperatura (`seguir`).

use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, leer, poner_campo, rf_escribir, rf_leer};
use crate::chip::Chip;
use crate::dpd_juegos;
use crate::iqk_8852b::Cadena;
use crate::sintonia::{Sintonia, convertidores_8852bt_sin_ancho};
use crate::transporte::Bus;

const TODO: u32 = 0xffff_ffff;

/// La potencia de envío (índice de la radio) con la que se empieza, y los
/// límites entre los que se la mueve.
const POTENCIA_INICIAL: u32 = 0x38;
const POTENCIA_MINIMA: i32 = 0x2e;
const POTENCIA_MAXIMA: i32 = 0x3f;

const DE_BANDA: [u32; 4] = [0x2344, 0x5800, 0x7800, 0x0704];
const DE_RADIO_8852B: [u32; 11] = [0xde, 0xdf, 0x8b, 0x90, 0x97, 0x85, 0x1e, 0x00, 0x02, 0x05, 0x10005];
const DE_RADIO_8852BT: [u32; 8] = [0xde, 0xdf, 0x8b, 0x90, 0x97, 0x85, 0x05, 0x10005];
/// Los registros del motor que se guardan (cadena A; la B está 0x100 más
/// arriba).
const DEL_MOTOR_8852B: [u32; 3] = [0x813c, 0x8124, 0x8120];
const DEL_MOTOR_8852BT: [u32; 14] = [
    0x813c, 0x8124, 0x8120, 0xc0d4, 0xc0d8, 0xc0c4, 0xc0ec, 0x823c, 0x8224, 0x8220, 0xc1d4, 0xc1d8, 0xc1c4, 0xc1ec,
];

/// Los convertidores y la banda base del 8852B durante la medida: registro,
/// máscara y valor de cada campo.
const PARA_MEDIR_8852B: [(u32, u32, u32); 29] = [
    (0x20fc, 0xffff_0000, 0x0303),
    (0x12b8, 1 << 30, 1),
    (0x32b8, 1 << 30, 1),
    (0x030c, 0xff00_0000, 0x13),
    (0x032c, 0xffff_0000, 0x0041),
    (0x12b8, 1 << 28, 1),
    (0x58c8, 1 << 24, 1),
    (0x78c8, 1 << 24, 1),
    (0x5864, 0xc000_0000, 3),
    (0x7864, 0xc000_0000, 3),
    (0x2008, 0x01ff_ffff, 0x01ff_ffff),
    (0x0c1c, 1 << 2, 1),
    (0x0700, 1 << 27, 1),
    (0x0c70, 0x0000_03ff, 0x3ff),
    (0x0c60, 0x0000_0003, 3),
    (0x0c6c, 1 << 0, 1),
    (0x58ac, 1 << 27, 1),
    (0x78ac, 1 << 27, 1),
    (0x0c3c, 1 << 9, 1),
    (0x2344, 1 << 31, 1),
    (0x4490, 1 << 31, 1),
    (0x12a0, 0x000f_f000, 0xbf),
    (0x32a0, 0x000f_0000, 0xb),
    (0x0700, 0x0700_0000, 5),
    (0x20fc, 0xffff_0000, 0x3333),
    (0x580c, 1 << 15, 1),
    (0x5800, 0x0000_ffff, 0),
    (0x780c, 1 << 15, 1),
    (0x7800, 0x0000_ffff, 0),
];

const DE_VUELTA_8852B: [(u32, u32, u32); 24] = [
    (0x20fc, 0xffff_0000, 0x0303),
    (0x12b8, 1 << 30, 0),
    (0x32b8, 1 << 30, 0),
    (0x5864, 0xc000_0000, 0),
    (0x7864, 0xc000_0000, 0),
    (0x2008, 0x01ff_ffff, 0),
    (0x0c1c, 1 << 2, 0),
    (0x0700, 1 << 27, 0),
    (0x0c70, 0x0000_03ff, 0x63),
    (0x12a0, 0x000f_f000, 0),
    (0x32a0, 0x000f_f000, 0),
    (0x0700, 0x0700_0000, 0),
    (0x5864, 1 << 29, 0),
    (0x7864, 1 << 29, 0),
    (0x20fc, 0xffff_0000, 0),
    (0x58c8, 1 << 24, 0),
    (0x78c8, 1 << 24, 0),
    (0x0c3c, 1 << 9, 0),
    (0x580c, 1 << 15, 0),
    (0x58e4, 0x1800_0000, 1),
    (0x58e4, 0x1800_0000, 2),
    (0x780c, 1 << 15, 0),
    (0x78e4, 0x1800_0000, 1),
    (0x78e4, 0x1800_0000, 2),
];

/// Lo mismo en el 8852BT.
const PARA_MEDIR_8852BT: [(u32, u32, u32); 16] = [
    (0x20fc, 0xffff_0000, 0x0303),
    (0x58c8, 1 << 24, 1),
    (0x78c8, 1 << 24, 1),
    (0x5864, 0xc000_0000, 3),
    (0x7864, 0xc000_0000, 3),
    (0x2008, 0x01ff_ffff, 0x01ff_ffff),
    (0x0c1c, 1 << 2, 1),
    (0x0700, 1 << 27, 1),
    (0x0c70, 0x0000_03ff, 0x3ff),
    (0x0c60, 0x0000_0003, 3),
    (0x0c6c, 1 << 0, 1),
    (0x58ac, 1 << 27, 1),
    (0x78ac, 1 << 27, 1),
    (0x0c3c, 1 << 9, 1),
    (0x2344, 1 << 31, 1),
    (0x4490, 1 << 31, 1),
];

/// Después de forzar los relojes, en el 8852BT.
const CON_RELOJES_8852BT: [(u32, u32, u32); 6] = [
    (0x0700, 0x0700_0000, 5),
    (0x12b8, 1 << 30, 1),
    (0x32b8, 1 << 30, 1),
    (0x030c, 0xff00_0000, 0x1f),
    (0x030c, 0xff00_0000, 0x13),
    (0x032c, 0xffff_0000, 0x0001),
];

const DE_VUELTA_8852BT: [(u32, u32, u32); 22] = [
    (0x20fc, 0xffff_0000, 0x0303),
    (0x12b8, 1 << 30, 0),
    (0x32b8, 1 << 30, 0),
    (0x5864, 0xc000_0000, 0),
    (0x7864, 0xc000_0000, 0),
    (0x2008, 0x01ff_ffff, 0),
    (0x0c1c, 1 << 2, 0),
    (0x0700, 1 << 27, 0),
    (0x0c70, 0x0000_03ff, 0x63),
    (0x12a0, 0x000f_f000, 0),
    (0x32a0, 0x000f_f000, 0),
    (0x0700, 0x0700_0000, 0),
    (0x20fc, 0xffff_0000, 0),
    (0x58c8, 1 << 24, 0),
    (0x78c8, 1 << 24, 0),
    (0x0c3c, 1 << 9, 0),
    (0x580c, 1 << 15, 0),
    (0x58e4, 0x1800_0000, 1),
    (0x58e4, 0x1800_0000, 2),
    (0x780c, 1 << 15, 0),
    (0x78e4, 0x1800_0000, 1),
    (0x78e4, 0x1800_0000, 2),
];

/// Las órdenes al motor de predistorsión.
#[derive(Clone, Copy)]
enum Orden {
    LazoDeRecepcion = 0x06,
    Sincronizar = 0x10,
    Medir = 0x11,
    Compresion = 0x13,
    GananciaDeRecepcion = 0x15,
    Preparar = 0x16,
    PotenciaDeEnvio = 0x19,
}

/// La ganancia de salida de la curva recién armada.
const GANANCIA_DE_SALIDA: u32 = 0x78;

/// Lo que hay que recordar de la calibración para seguir a la temperatura.
pub enum Seguimiento {
    /// Las dos cadenas del 8852A, el 8852B y el 8852BT.
    Dos {
        cinco: bool,
        lazo: bool,
        /// La temperatura de cada cadena cuando se armó su curva, si se armó.
        termica: [Option<u32>; 2],
    },
    /// La del 8851B, con la temperatura que anotó el motor.
    Una(u32),
    /// Las del primer corte del 8852C.
    PrimerCorte([Option<u32>; 2]),
}

/// Lee el termómetro de la radio de una cadena.
pub(crate) fn temperatura(r: &mut Regs<Bus>, chip: Chip, n: u8) -> Result<u32, Fallo> {
    for v in [1, 0, 1] {
        rf_escribir(r, chip, n, 0x42, 1 << 19, v)?;
    }
    espera::pausa_us(200);
    rf_leer(r, chip, n, 0x42, 0x7e)
}

/// El primer corte del 8852C corre la salida de la curva con la mitad del
/// cambio de temperatura.
fn seguir_primer_corte(r: &mut Regs<Bus>, chip: Chip, termica: [Option<u32>; 2]) -> Result<(), Fallo> {
    for (n, al_calibrar) in (0u8..).zip(termica) {
        let Some(al_calibrar) = al_calibrar else { continue };
        let ahora = temperatura(r, chip, n)?;
        if ahora == 0 {
            continue;
        }
        let cambio = (al_calibrar as i32 - ahora as i32) / 2;
        let indice = campo(r, 0x1c60 + (u32::from(n) << 13), 0x3f);
        if campo(r, 0x80f4, 1 << 29) == 0 && indice != 0 {
            let salida = (GANANCIA_DE_SALIDA as i32 - cambio) as u32 & 0x1ff;
            poner_campo(r, 0x81b4 + (u32::from(n) << 8), 0x07fc_0000, salida);
        }
    }
    r.comprobar("seguir la predistorsión con la temperatura")
}

/// Corre la salida de cada curva según cuánto cambió la temperatura.
pub fn seguir(r: &mut Regs<Bus>, chip: Chip, de: &Seguimiento) -> Result<(), Fallo> {
    let (cinco, lazo, termica) = match *de {
        Seguimiento::Dos { cinco, lazo, termica } => (cinco, lazo, termica),
        Seguimiento::Una(termica) => return dpd_juegos::seguir(r, termica),
        Seguimiento::PrimerCorte(termica) => return seguir_primer_corte(r, chip, termica),
    };
    for (n, al_calibrar) in (0u8..).zip(termica) {
        let Some(al_calibrar) = al_calibrar else { continue };
        let ahora = temperatura(r, chip, n)?;
        if ahora == 0 {
            continue;
        }
        let cambio = al_calibrar as i32 - ahora as i32;
        let cambio = if cinco { cambio * 5 / 2 } else { cambio * 3 / 2 };
        let cadena = u32::from(n);
        let potencias = 0x1c60 + (cadena << 13);
        let indice = campo(r, potencias, 0x3f);
        let salida = GANANCIA_DE_SALIDA as i32
            + if !lazo {
                cambio
            } else {
                let de_banda_base = i32::from((campo(r, potencias, 0x00ff_0000) as u8) as i8);
                let de_punto = campo(r, 0x1c04 + (cadena << 13), 0x7) as i32;
                let mut desvio = i32::from((campo(r, potencias, 0xff00_0000) as u8) as i8);
                if campo(r, 0x81c8 + (cadena << 8), 1 << 15) == 1 {
                    desvio = 0;
                }
                let termico = if indice != 0 { desvio + cambio } else { 0 };
                if campo(r, 0x58d4 + (cadena << 13), 0xf000_0000) == 0 {
                    de_punto - de_banda_base + termico
                } else {
                    termico
                }
            };
        if campo(r, 0x80f0, 1 << 31) == 0 && indice != 0 {
            let salida = salida as u32 & 0x1ff;
            let d = 0x81b4 + (cadena << 8);
            poner_campo(r, d, 0x0000_01ff, salida);
            poner_campo(r, d, 0x01ff_0000, salida);
        }
    }
    r.comprobar("seguir la predistorsión con la temperatura")
}

/// El motor puesto en una cadena.
struct Motor<'a> {
    c: Cadena<'a>,
    bt: bool,
    ancho_80: bool,
}

impl Motor<'_> {
    fn ordenar(&mut self, orden: Orden) {
        let n = u32::from(self.c.n);
        escribir(self.c.r, 0x8000, (orden as u32) << 8 | (0x19 + (n << 4)));
        let plazo = if self.bt { 30_000 } else { 20_000 };
        let r = &mut *self.c.r;
        espera::hasta(plazo, || campo(r, 0xbff8, 0xff) == 0x55);
        espera::pausa_us(1);
        escribir(r, 0x80d4, 0x0003_0000);
        espera::hasta(2000, || campo(r, 0x80fc, 0xffff) == 0x8000);
        poner_campo(r, 0x8010, 0xff, 0);
    }

    /// Una orden que necesita la radio puesta a mano.
    fn ordenar_con_radio(&mut self, orden: Orden) {
        poner_campo(self.c.r, 0x5864, 1 << 29, 1);
        self.ordenar(orden);
        poner_campo(self.c.r, 0x5864, 1 << 29, 0);
    }

    /// El informe del motor elegido por `cual`.
    fn informe(&mut self, cual: u32) -> u32 {
        poner_campo(self.c.r, 0x80d4, 0x003f_0000, cual);
        leer(self.c.r, 0x80fc)
    }

    fn potencia_de_envio(&mut self, indice: u32) -> Result<(), Fallo> {
        self.c.rf(0x10001, TODO_RF, indice.min(POTENCIA_MAXIMA as u32))?;
        self.ordenar_con_radio(Orden::PotenciaDeEnvio);
        Ok(())
    }

    /// Baja la potencia `cuanto` pasos (la sube si es negativo).
    fn corregir_potencia(&mut self, actual: u32, cuanto: i32) -> Result<u32, Fallo> {
        let nueva = (actual as i32 - cuanto).clamp(POTENCIA_MINIMA, POTENCIA_MAXIMA) as u32;
        self.potencia_de_envio(nueva)?;
        Ok(nueva)
    }

    /// La radio puesta para escucharse a sí misma.
    fn radio(&mut self) -> Result<(), Fallo> {
        let c = &mut self.c;
        c.rf(0x00, TODO_RF, 0x50220)?;
        if c.cinco {
            c.rf(0x8c, 0xfe00, 0x5)?;
            c.rf(0xdf, 1 << 12, 1)?;
            c.rf(0x9e, 1 << 8, 1)?;
            c.rf(0x8b, TODO_RF, 0x920fc)?;
            c.rf(0x90, TODO_RF, 0x002c0)?;
            c.rf(0x97, TODO_RF, 0x38800)?;
        } else {
            c.rf(0x83, 0xff, 0xf2)?;
            c.rf(0xdf, 1 << 12, 1)?;
            c.rf(0x9e, 1 << 8, 1)?;
        }
        c.rf(0xde, 1 << 2, 1)?;
        c.rf(0x1a, 0x7000, u32::from(c.ancho) + 1)?;
        c.rf(0x1a, 0x0c00, 0)?;

        // La continua de la recepción, ya con la radio así.
        if !self.bt {
            c.rf(0x8f, 0x0c00, 0x3)?;
            c.rf(0x93, 0xf, 0)?;
        }
        c.rf(0x92, 0x1, 0)?;
        c.rf(0x92, 0x1, 1)?;
        espera::pausa_us(if self.bt { 600 } else { 1000 });
        Ok(())
    }

    /// Mide el lazo de recepción, para el canal de 80 MHz.
    fn lazo_de_recepcion(&mut self, ganancia: u32, canal: u32) -> Result<(), Fallo> {
        self.c.bb(0x8124, 0x000f, 0);
        poner_campo(self.c.r, 0x8074, 1 << 31, 1);
        self.c.rf(0x1f, TODO_RF, canal)?;
        self.c.rf(0x00, 0x000f_0000, 0xd)?;
        self.c.rf(0x20, 1 << 5, 1)?;
        let atenuador = match ganancia {
            0x11.. => 0x13,
            0..=0x0a => 0x00,
            _ => 0x05,
        };
        self.c.rf(0x98, 0x7f, atenuador)?;
        self.c.rf(0x85, 0x3, 0)?;
        self.c.rf(0x1e, 1 << 19, 0)?;
        self.c.rf(0x1e, TODO_RF, 0x80014)?;
        espera::pausa_us(if self.bt { 100 } else { 70 });
        poner_campo(self.c.r, 0x802c, 0x0fff_0000, 0x025);
        self.ordenar_con_radio(Orden::LazoDeRecepcion);
        self.c.rf(0x20, 1 << 5, 0)?;
        poner_campo(self.c.r, 0x8074, 1 << 31, 0);
        poner_campo(self.c.r, 0x80d0, 0x0030_0000, 0);
        self.c.bb(0x81dc, 1 << 1, 1);
        self.c.rf(0x00, 0x000f_0000, 0x5)
    }

    /// Sin corrección de la recepción, para los canales angostos.
    fn sin_correccion_de_recepcion(&mut self) {
        self.c.bb(0x813c, 1 << 2, 1);
        self.c.bb(0x813c, 1 << 0, 1);
    }

    /// Si la sincronización del motor con su propia señal salió mal.
    fn sincronizacion_mala(&mut self) -> bool {
        let correlacion = (self.informe(0) >> 8) & 0xff;
        let continua = self.informe(0x9);
        let magnitud = |v: u32| (((v & 0xfff) as i32) << 20 >> 20).unsigned_abs();
        magnitud(continua >> 16) > 200 || magnitud(continua) > 200 || correlacion < 170
    }

    fn compresion(&mut self) -> u32 {
        if !self.bt {
            self.c.bb(0x81ac, 0xff00_0000, 0x90);
        }
        self.ordenar(Orden::Compresion);
        poner_campo(self.c.r, 0x80d4, 0x003f_0000, 0x6);
        poner_campo(self.c.r, 0x80bc, 1 << 14, 1);
        (leer(self.c.r, 0x80fc) >> 4) & 0xf
    }

    /// Si la señal comprimió más que el criterio ya en el primer punto.
    fn comprime_de_entrada(&mut self) -> bool {
        poner_campo(self.c.r, 0x80d4, 0x00ff_0000, 0x06);
        poner_campo(self.c.r, 0x80bc, 1 << 14, 0);
        poner_campo(self.c.r, 0x80c0, 0x00ff_0000, 0x08);
        let potencia = |r: &mut Regs<Bus>, punto: u32| {
            poner_campo(r, 0x80c0, 0xff00_0000, punto);
            let v = leer(r, 0x80fc);
            let magnitud = |v: u32| (((v & 0xfff) as i32) << 20 >> 20).unsigned_abs();
            let (i, q) = (magnitud(v >> 16), magnitud(v));
            i * i + q * q
        };
        let primero = potencia(self.c.r, 0x00);
        let ultimo = potencia(self.c.r, 0x1f);
        primero >= ultimo.saturating_mul(8) / 5
    }

    /// Ajusta las ganancias hasta que el amplificador quede en el punto de
    /// compresión buscado. Devuelve la potencia de envío, o nada si el motor no
    /// logró escucharse.
    fn ajustar_ganancias(&mut self) -> Result<Option<u32>, Fallo> {
        #[derive(PartialEq)]
        enum Paso {
            Sincronizar,
            Recepcion,
            Compresion,
            Bajar,
            Subir,
        }
        let mut paso = Paso::Sincronizar;
        let mut potencia = POTENCIA_INICIAL;
        let mut vueltas = 0;
        let mut al_tope = false;
        let mut correccion = 0;
        let mut digital = 0;
        let mut ganancia = (self.c.leer_rf(0x00)? >> 5) & 0x1f;
        let canal = self.c.leer_rf(0x18)?;
        // El tope de pasos evita quedarse si el motor contesta siempre igual.
        for _ in 0..200 {
            if vueltas >= 6 {
                break;
            }
            match paso {
                Paso::Sincronizar => {
                    self.ordenar(Orden::Sincronizar);
                    if self.bt && vueltas == 0 {
                        if self.ancho_80 {
                            self.lazo_de_recepcion(ganancia, canal)?;
                        } else {
                            self.sin_correccion_de_recepcion();
                        }
                    }
                    if self.sincronizacion_mala() {
                        return Ok(None);
                    }
                    digital = (self.informe(0) >> 16) & 0xfff;
                    correccion = correccion_de_ganancia(digital);
                    paso = if al_tope || (self.bt && correccion == 0) {
                        Paso::Compresion
                    } else {
                        Paso::Recepcion
                    };
                }
                Paso::Recepcion => {
                    ganancia = (self.c.leer_rf(0x00)? >> 5) & 0x1f;
                    let nueva = ganancia as i32 + correccion;
                    al_tope |= !(0..=0x1f).contains(&nueva);
                    ganancia = nueva.clamp(0, 0x1f) as u32;
                    self.c.rf(0x00, 0x03e0, ganancia)?;
                    if self.bt {
                        if self.ancho_80 {
                            self.lazo_de_recepcion(ganancia, canal)?;
                        }
                    } else if correccion != 0 || vueltas == 0 {
                        if self.ancho_80 {
                            let ahora = (self.c.leer_rf(0x00)? >> 5) & 0x1f;
                            self.lazo_de_recepcion(ahora, canal)?;
                        } else {
                            self.sin_correccion_de_recepcion();
                        }
                    }
                    paso = if !(342..=1922).contains(&digital) { Paso::Sincronizar } else { Paso::Compresion };
                    vueltas += 1;
                }
                Paso::Compresion => {
                    let indice = self.compresion();
                    if (indice == 0 && self.comprime_de_entrada()) || indice >= 7 {
                        paso = Paso::Bajar;
                    } else if indice == 0 {
                        paso = Paso::Subir;
                    } else {
                        potencia = self.corregir_potencia(potencia, indice as i32)?;
                        break;
                    }
                }
                Paso::Bajar => {
                    if potencia == POTENCIA_MINIMA as u32 {
                        break;
                    }
                    potencia = self.corregir_potencia(potencia, 3)?;
                    paso = Paso::Compresion;
                    vueltas += 1;
                }
                Paso::Subir => {
                    if potencia == POTENCIA_MAXIMA as u32 {
                        break;
                    }
                    potencia = self.corregir_potencia(potencia, -2)?;
                    paso = Paso::Compresion;
                    vueltas += 1;
                }
            }
        }
        Ok(Some(potencia))
    }

    /// Arma la curva de la cadena. Contesta si salió.
    fn calibrar(&mut self, escala: u32) -> Result<bool, Fallo> {
        let n = u32::from(self.c.n);
        // La radio deja de obedecer a la banda base.
        self.c.rf(0x05, 0x1, 0)?;
        self.c.rf(0x10005, 0x1, 0)?;
        escribir(self.c.r, 0x8008, 0x0000_0080);
        escribir(self.c.r, 0x8088, 0x807f_030a);
        self.c.bb(0x8120, TODO, 0xce00_0a08);
        self.potencia_de_envio(POTENCIA_INICIAL)?;
        self.radio()?;

        let generador = match self.c.ancho {
            2 => 0,
            1 => 2,
            _ => 1,
        };
        poner_campo(self.c.r, 0x806c, 0x6, generador);
        self.ordenar(Orden::Preparar);

        let modo = if self.bt { 0x50220 } else { self.c.leer_rf(0x00)? };
        poner_campo(self.c.r, 0x8078, 0x000f_ffff, modo);
        self.ordenar_con_radio(Orden::GananciaDeRecepcion);
        // La tabla donde queda la curva.
        self.c.bb(0x81ac, 0xff00_0000, 0x90);

        let Some(potencia) = self.ajustar_ganancias()? else {
            return Ok(false);
        };
        // El orden del polinomio: en 5 GHz angosto alcanza con el primero.
        let (orden, normal, manual, marca) = if !self.ancho_80 && self.c.cinco { (2, 0, 0, 0) } else { (0, 3, 1, 3) };
        poner_campo(self.c.r, 0x80a0, 0x3, orden);
        poner_campo(self.c.r, 0x80a0, 0x1f00, normal);
        poner_campo(self.c.r, 0x8070, 0xf000_0000, manual);
        self.ordenar(Orden::Medir);
        self.c.rf(0x00, 0x000f_0000, 0x3)?;

        self.c.bb(0x8104, 1 << 8, 0);
        self.c.bb(0x81c4, 0x3f00, potencia);
        self.c.bb(0x81b4, 0x01ff_0000, GANANCIA_DE_SALIDA);
        self.c.bb(0x81dc, 1 << 16, 1);
        self.c.bb(0x81dc, 1 << 16, 0);
        self.c.bb(0x81bc, TODO, if escala == 0x7f { 0x007f_7f7f } else { 0x005b_5b5b });
        self.c.bb(0x81bc, 0x0600_0000, marca);
        self.c.bb(0x81a0, TODO, 0);
        poner_campo(self.c.r, 0x8070, 1 << 31, 0);

        // Prende o apaga la corrección de la cadena.
        if self.bt {
            poner_campo(self.c.r, 0x81bc + (n << 8), 1 << 24, 1);
        } else {
            let orden = 0x3 >> (leer(self.c.r, 0x80a0) & 0x3);
            self.c.bb(0x81bc, 0xff00_0000, orden << 1 | 1);
        }
        Ok(true)
    }
}

/// Cuánto corregir la ganancia de recepción según la ganancia digital que hizo
/// falta para sincronizar.
fn correccion_de_ganancia(digital: u32) -> i32 {
    const LIMITES: [u32; 15] = [
        0xbf1, 0xaa5, 0x97d, 0x875, 0x789, 0x6b7, 0x5fc, 0x556, 0x4c1, 0x43d, 0x3c7, 0x35e, 0x2ac, 0x262, 0x220,
    ];
    const CORRECCIONES: [i32; 16] = [6, 6, 5, 4, 3, 2, 1, 0, -1, -2, -3, -4, -5, -6, -7, -8];
    let debajo = LIMITES.iter().take_while(|l| digital < **l).count();
    CORRECCIONES.get(debajo).copied().unwrap_or(0)
}

/// Apaga la predistorsión de una cadena: envía tal cual.
fn apagar(r: &mut Regs<Bus>, bt: bool, n: u8) {
    let d = 0x81bc + (u32::from(n) << 8);
    if bt {
        poner_campo(r, d, 1 << 24, 0);
    } else {
        let orden = 0x3 >> (leer(r, 0x80a0) & 0x3);
        poner_campo(r, d, 0xff00_0000, orden << 1);
    }
}

fn medir_las_dos(r: &mut Regs<Bus>, chip: Chip, s: &Sintonia, escala: u32) -> Result<[Option<u32>; 2], Fallo> {
    let mut termica = [None; 2];
    let bt = chip == Chip::R8852bt;
    let ancho_80 = s.ancho == 2;
    if bt {
        for (dir, mascara, valor) in PARA_MEDIR_8852BT {
            poner_campo(r, dir, mascara, valor);
        }
        for cadena in 0..2u32 {
            let propio = 0x12a0 + (cadena << 13);
            // Envío a 960 MHz y recepción a 1920 MHz.
            poner_campo(r, propio, 1 << 15, 0);
            poner_campo(r, propio, 0x7000, 7);
            poner_campo(r, propio, 1 << 15, 1);
            poner_campo(r, propio, 1 << 19, 0);
            poner_campo(r, propio, 0x0007_0000, 3);
            poner_campo(r, propio, 1 << 19, 1);
            convertidores_8852bt_sin_ancho(r, cadena);
            let base = cadena << 8;
            poner_campo(r, 0xc0d4 + base, 0x7800, 0);
            poner_campo(r, 0xc0d4 + base, 0x0c00_0000, 0x2);
            poner_campo(r, 0xc0d8 + base, 0x1e0, 0x4);
            poner_campo(r, 0xc0c4 + base, 0x003e_0000, 0x6);
            poner_campo(r, 0xc0ec + base, 0x00ff_0000, 0x3);
            poner_campo(r, 0x0704, 0x300, 2);
        }
        for (dir, mascara, valor) in CON_RELOJES_8852BT {
            poner_campo(r, dir, mascara, valor);
            espera::pausa_us(1);
        }
        poner_campo(r, 0x032c, 0xffff_0000, 0x0041);
        poner_campo(r, 0x12b8, 1 << 28, 1);
        poner_campo(r, 0x20fc, 0xffff_0000, 0x3333);
        poner_campo(r, 0x580c, 1 << 15, 1);
        poner_campo(r, 0x5800, 0xffff, 0);
        poner_campo(r, 0x780c, 1 << 15, 1);
        poner_campo(r, 0x7800, 0xffff, 0);
    } else {
        for (dir, mascara, valor) in PARA_MEDIR_8852B {
            poner_campo(r, dir, mascara, valor);
        }
        if ancho_80 {
            poner_campo(r, 0xc0d8, 1 << 13, 1);
            poner_campo(r, 0xc1d8, 1 << 13, 1);
        }
    }

    for (n, t) in (0u8..).zip(termica.iter_mut()) {
        let ahora = temperatura(r, chip, n)?;
        let mut motor = Motor { c: Cadena { r: &mut *r, chip, n, cinco: s.cinco, ancho: s.ancho }, bt, ancho_80 };
        if motor.calibrar(escala)? {
            *t = Some(ahora);
        } else {
            apagar(r, bt, n);
        }
    }
    Ok(termica)
}

/// Calibra las dos cadenas en el canal puesto. `lazo` dice si el lazo de
/// potencia está andando (se lo detiene mientras tanto) y `corte` es la
/// revisión del chip. No puede haber envíos en curso.
pub fn calibrar(r: &mut Regs<Bus>, chip: Chip, s: &Sintonia, lazo: bool, corte: u8) -> Result<Seguimiento, Fallo> {
    let bt = chip == Chip::R8852bt;
    // Si entre el retroceso de OFDM y la escala de envío ya hay lugar de sobra,
    // el retroceso de la predistorsión lo hace la banda base.
    let escala = if campo(r, 0x44a0, 0x0001_f000) + campo(r, 0x44a0, 0x7f) >= 44 {
        for base in [0, 0x100] {
            poner_campo(r, 0x81bc + base, 0x007f_ffff, 0x007f_7f7f);
        }
        0x7f
    } else {
        0x5b
    };

    let de_banda = DE_BANDA.map(|d| leer(r, d));
    // En el 8852BT la lista ya trae las dos cadenas.
    let motor: Vec<u32> = if bt {
        DEL_MOTOR_8852BT.to_vec()
    } else {
        DEL_MOTOR_8852B.iter().flat_map(|&d| [d, d + 0x100]).collect()
    };
    let del_motor: Vec<u32> = motor.iter().map(|&d| leer(r, d)).collect();
    let radio: &[u32] = if bt { &DE_RADIO_8852BT } else { &DE_RADIO_8852B };
    let mut de_radio = [[0; 11]; 2];
    for (n, guardados) in (0u8..).zip(de_radio.iter_mut()) {
        for (v, &dir) in guardados.iter_mut().zip(radio) {
            *v = rf_leer(r, chip, n, dir, TODO_RF)?;
        }
    }
    if lazo {
        for d in [0x5818, 0x7818] {
            poner_campo(r, d, 1 << 30, 1);
        }
    }

    let salio = medir_las_dos(r, chip, s, escala);

    let vuelta: &[(u32, u32, u32)] = if bt { &DE_VUELTA_8852BT } else { &DE_VUELTA_8852B };
    for &(dir, mascara, valor) in vuelta {
        poner_campo(r, dir, mascara, valor);
    }
    if !bt && s.ancho == 2 {
        poner_campo(r, 0xc0d8, 1 << 13, 0);
        poner_campo(r, 0xc1d8, 1 << 13, 0);
    }
    for (v, d) in de_banda.into_iter().zip(DE_BANDA) {
        escribir(r, d, v);
    }
    escribir(r, 0x8008, 0);
    escribir(r, 0x8088, 0x8000_0000);
    if bt || corte > 0 {
        poner_campo(r, 0x81c8, 1 << 15, 1);
        poner_campo(r, 0x82c8, 1 << 15, 1);
    }
    for (&d, &v) in motor.iter().zip(&del_motor) {
        escribir(r, d, v);
    }
    for (n, guardados) in (0u8..).zip(de_radio) {
        for (v, &dir) in guardados.into_iter().zip(radio) {
            rf_escribir(r, chip, n, dir, TODO_RF, v)?;
        }
    }
    if lazo {
        for d in [0x5818, 0x7818] {
            poner_campo(r, d, 1 << 30, 0);
        }
    }
    let termica = salio?;
    r.comprobar("calibrar la predistorsión del amplificador")?;
    Ok(Seguimiento::Dos { cinco: s.cinco, lazo, termica })
}
