//! Calibración de fase y cuadratura (IQK) del 8852B, en cada canal y por
//! cadena: primero la fuga del oscilador local, después el envío y la
//! recepción. La hace el secuenciador de la banda base (NCTL), que se cargó con
//! las tablas; acá se prepara cada medida, se dispara y se mira si salió bien.

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, leer, poner_campo, rf_escribir, rf_leer};
use crate::chip::Chip;
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8852b;
const TODO: u32 = 0xffff_ffff;

/// Los registros que la calibración toca y hay que devolver como estaban.
const DE_BANDA: [u32; 3] = [0x2344, 0x5800, 0x7800];
const DE_RADIO: [u32; 11] = [0xde, 0xdf, 0x8b, 0x90, 0x97, 0x85, 0x1e, 0x00, 0x02, 0x05, 0x10005];

/// La banda base y el MAC preparados para medir las dos cadenas:
/// (registro, máscara, valor).
const PREPARAR: &[(u32, u32, u32)] = &[
    (0x20fc, 0xffff_0000, 0x0303),
    (0x5864, 0x1800_0000, 0x3),
    (0x7864, 0x1800_0000, 0x3),
    (0x12b8, 0x4000_0000, 0x1),
    (0x32b8, 0x4000_0000, 0x1),
    (0x030c, 0xff00_0000, 0x13),
    (0x032c, 0xffff_0000, 0x0041),
    (0x12b8, 0x1000_0000, 0x1),
    (0x58c8, 0x0100_0000, 0x1),
    (0x78c8, 0x0100_0000, 0x1),
    (0x5864, 0xc000_0000, 0x3),
    (0x7864, 0xc000_0000, 0x3),
    (0x2008, 0x01ff_ffff, 0x1ff_ffff),
    (0x0c1c, 0x0000_0004, 0x1),
    (0x0700, 0x0800_0000, 0x1),
    (0x0c70, 0x0000_03ff, 0x3ff),
    (0x0c60, 0x0000_0003, 0x3),
    (0x0c6c, 0x0000_0001, 0x1),
    (0x58ac, 0x0800_0000, 0x1),
    (0x78ac, 0x0800_0000, 0x1),
    (0x0c3c, 0x0000_0200, 0x1),
    (0x2344, 0x8000_0000, 0x1),
    (0x4490, 0x8000_0000, 0x1),
    (0x12a0, 0x0000_7000, 0x7),
    (0x12a0, 0x0000_8000, 0x1),
    (0x12a0, 0x0007_0000, 0x3),
    (0x12a0, 0x0008_0000, 0x1),
    (0x32a0, 0x0007_0000, 0x3),
    (0x32a0, 0x0008_0000, 0x1),
    (0x0700, 0x0100_0000, 0x1),
    (0x0700, 0x0600_0000, 0x2),
    (0x20fc, 0xffff_0000, 0x3333),
];

const DEVOLVER: &[(u32, u32, u32)] = &[
    (0x20fc, 0xffff_0000, 0x0303),
    (0x12b8, 0x4000_0000, 0x0),
    (0x32b8, 0x4000_0000, 0x0),
    (0x5864, 0xc000_0000, 0x0),
    (0x7864, 0xc000_0000, 0x0),
    (0x2008, 0x01ff_ffff, 0x0),
    (0x0c1c, 0x0000_0004, 0x0),
    (0x0700, 0x0800_0000, 0x0),
    (0x0c70, 0x0000_001f, 0x03),
    (0x0c70, 0x0000_03e0, 0x03),
    (0x12a0, 0x000f_f000, 0x00),
    (0x32a0, 0x000f_f000, 0x00),
    (0x0700, 0x0700_0000, 0x0),
    (0x20fc, 0xffff_0000, 0x0000),
    (0x58c8, 0x0100_0000, 0x0),
    (0x78c8, 0x0100_0000, 0x0),
    (0x0c3c, 0x0000_0200, 0x0),
    (0x2344, 0x8000_0000, 0x0),
];

/// Ganancia de la radio y atenuadores de cada uno de los cuatro grupos de la
/// recepción.
struct Recepcion {
    ganancia: [u32; 4],
    atenuador_2: [u32; 4],
    atenuador_1: [u32; 4],
}

const RECEPCION_2: Recepcion =
    Recepcion { ganancia: [0x212, 0x21c, 0x350, 0x360], atenuador_2: [0x00, 0x00, 0x28, 0x5f], atenuador_1: [3, 3, 2, 1] };
const RECEPCION_5: Recepcion =
    Recepcion { ganancia: [0x190, 0x198, 0x350, 0x352], atenuador_2: [0x0f, 0x0f, 0x3f, 0x7f], atenuador_1: [3, 1, 0, 0] };

/// Los grupos de envío: rango de seguimiento, ganancia de banda base y puntos
/// de la medida.
struct Envio {
    seguimiento: [u32; 4],
    ganancia: [u32; 4],
    puntos: [u32; 4],
}

const ENVIO_2: Envio =
    Envio { seguimiento: [4, 4, 6, 6], ganancia: [0x08, 0x0e, 0x06, 0x0e], puntos: [0x09, 0x12, 0x1b, 0x24] };
const ENVIO_5: Envio =
    Envio { seguimiento: [3, 3, 6, 6], ganancia: [0x08, 0x0e, 0x06, 0x0e], puntos: [0x12, 0x12, 0x12, 0x1b] };

/// Las órdenes del secuenciador.
#[derive(Clone, Copy)]
enum Medida {
    FugaGruesa,
    FugaFina,
    FugaAmplificador,
    Envio,
    Recepcion,
}

/// Una cadena que se está calibrando (también la usa el 8852BT).
pub(crate) struct Cadena<'a> {
    pub(crate) r: &'a mut Regs<Bus>,
    pub(crate) chip: Chip,
    pub(crate) n: u8,
    pub(crate) cinco: bool,
    /// 0 para 20 MHz, 1 para 40 y 2 para 80.
    pub(crate) ancho: u8,
}

impl Cadena<'_> {
    /// El registro de banda base de esta cadena.
    pub(crate) fn bb(&mut self, dir: u32, mascara: u32, valor: u32) {
        poner_campo(self.r, dir + (u32::from(self.n) << 8), mascara, valor);
    }

    pub(crate) fn rf(&mut self, dir: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
        rf_escribir(self.r, self.chip, self.n, dir, mascara, valor)
    }

    pub(crate) fn leer_rf(&mut self, dir: u32) -> Result<u32, Fallo> {
        rf_leer(self.r, self.chip, self.n, dir, TODO_RF)
    }

    /// Espera al secuenciador y dice si la medida falló.
    fn resultado(&mut self) -> bool {
        let r = &mut *self.r;
        let listo = espera::hasta(8200, || campo(r, 0xbff8, 0xff) == 0x55);
        espera::pausa_us(200);
        let fallo = !listo || campo(r, 0x8008, 1 << 26) != 0;
        poner_campo(r, 0x8010, 0xff, 0);
        fallo
    }

    /// Dispara una medida y dice si falló.
    fn medir(&mut self, que: Medida) -> bool {
        let propia = 1u32 << (4 + self.n);
        let ancho = u32::from(self.ancho);
        let (orden, por_bb) = match que {
            Medida::FugaGruesa => (0x108 | propia, 1),
            Medida::FugaFina => (0x208 | propia, 1),
            Medida::FugaAmplificador => (0x308 | propia, 1),
            Medida::Envio => (0x008 | propia | ((0x8 + ancho) & 0xf) << 8, 0),
            Medida::Recepcion => (0x008 | propia | ((0xb + ancho) & 0xf) << 8, 1),
        };
        poner_campo(self.r, 0x5864, 1 << 29, por_bb);
        escribir(self.r, 0x8000, orden + 1);
        espera::pausa_us(1);
        let fallo = self.resultado();
        poner_campo(self.r, 0x5864, 1 << 29, 0);
        fallo
    }

    fn reloj_de_envio(&mut self) {
        let r = &mut *self.r;
        poner_campo(r, 0x12b8, 1 << 30, 1);
        poner_campo(r, 0x32b8, 1 << 30, 1);
        espera::pausa_us(1);
        poner_campo(r, 0x030c, 0xff00_0000, 0x1f);
        espera::pausa_us(1);
        poner_campo(r, 0x030c, 0xff00_0000, 0x13);
        poner_campo(r, 0x032c, 0xffff_0000, 0x0001);
        espera::pausa_us(1);
        poner_campo(r, 0x032c, 0xffff_0000, 0x0041);
    }

    fn reloj_de_recepcion(&mut self) {
        let ochenta = self.ancho == 2;
        let r = &mut *self.r;
        poner_campo(r, 0x12b8, 1 << 30, 1);
        poner_campo(r, 0x32b8, 1 << 30, 1);
        espera::pausa_us(1);
        poner_campo(r, 0x030c, 0xff00_0000, 0x0f);
        espera::pausa_us(1);
        poner_campo(r, 0x030c, 0xff00_0000, 0x03);
        poner_campo(r, 0x032c, 0xffff_0000, 0xa001);
        espera::pausa_us(1);
        poner_campo(r, 0x032c, 0xffff_0000, 0xa041);
        for reloj in [0x12a0, 0x32a0] {
            poner_campo(r, reloj, 0x0007_0000, if ochenta { 2 } else { 1 });
            poner_campo(r, reloj, 1 << 19, 1);
        }
        poner_campo(r, 0x0700, 1 << 24, 1);
        poner_campo(r, 0x0700, 0x0600_0000, u32::from(ochenta));
    }

    /// La radio puesta para medir la fuga y el envío.
    fn radio_de_envio(&mut self) -> Result<(), Fallo> {
        if self.cinco {
            self.rf(0x85, 0x3, 0)?;
            self.rf(0x60, 0x7, 1)?;
        } else {
            self.rf(0x90, 0x300, 0)?;
            self.rf(0x51, 1 << 19, 0)?;
            self.rf(0x51, 1 << 11, 0)?;
            self.rf(0x52, 1 << 11, 1)?;
        }
        self.rf(0x55, 0x1f, 0)?;
        self.rf(0xef, 1 << 2, 1)?;
        self.rf(0x33, 0xff, if self.cinco { 0x80 } else { 0x00 })?;
        self.rf(0x00, 0xf_fff0, 0x403e)?;
        espera::pausa_us(1);
        Ok(())
    }

    /// La fuga del oscilador local: gruesa, amplificador, fina y amplificador
    /// otra vez. Contesta si quedó fuera de margen.
    fn fuga(&mut self) -> Result<bool, Fallo> {
        self.bb(0x802c, 0x0fff, 0x021);
        self.rf(0x11, 0x3, 0)?;
        self.rf(0x11, 0x70, if self.cinco { 4 } else { 6 })?;
        for (ganancia, puntos, medida) in [
            (0x00, 0x09, Medida::FugaGruesa),
            (0x12, 0x24, Medida::FugaAmplificador),
            (0x00, 0x09, Medida::FugaFina),
            (0x12, 0x24, Medida::FugaAmplificador),
        ] {
            self.rf(0x11, 0x1_f000, ganancia)?;
            self.bb(0x81cc, TODO, puntos);
            if matches!(medida, Medida::FugaFina) {
                self.bb(0x802c, 0x0fff, 0x021);
            }
            self.medir(medida);
        }
        // Los códigos que quedaron tienen que estar lejos de los extremos.
        let mezclador = self.leer_rf(0x58)?;
        let amplificador = self.leer_rf(0x0a)?;
        let (i, q) = (mezclador >> 15 & 0x1f, mezclador >> 10 & 0x1f);
        let (vi, vq) = (amplificador >> 14 & 0x3f, amplificador >> 4 & 0x3f);
        Ok([i, q].iter().any(|v| !(0x2..=0x1d).contains(v)) || [vi, vq].iter().any(|v| !(0x2..=0x3d).contains(v)))
    }

    /// El envío, en cuatro potencias.
    fn envio(&mut self) -> Result<(), Fallo> {
        let grupos = if self.cinco { &ENVIO_5 } else { &ENVIO_2 };
        let mut mal = false;
        for g in 0..4usize {
            self.rf(0x11, 0x3, 0)?;
            self.rf(0x11, 0x70, grupos.seguimiento.get(g).copied().unwrap_or(0))?;
            self.rf(0x11, 0x1_f000, grupos.ganancia.get(g).copied().unwrap_or(0))?;
            self.bb(0x81cc, TODO, grupos.puntos.get(g).copied().unwrap_or(0));
            self.bb(0x8154, 1 << 8, 1);
            self.bb(0x8154, 1 << 4, 1);
            self.bb(0x8154, 1 << 2, 0);
            self.bb(0x8154, 0x3, g as u32);
            poner_campo(self.r, 0x8010, 0xff, 0);
            mal |= self.medir(Medida::Envio);
        }
        // Con un grupo mal se deja sin filtro de corrección.
        self.bb(0x8124, 0x0f00, if mal { 0 } else { 0x5 });
        Ok(())
    }

    /// La recepción, en cuatro ganancias. Contesta si salió mal.
    fn recepcion(&mut self) -> Result<bool, Fallo> {
        self.rf(0x00, 0xf_0000, 0xc)?;
        self.rf(0x20, if self.cinco { 1 << 7 } else { 1 << 8 }, 1)?;
        let sintonia = self.leer_rf(0x18)?;
        self.rf(0x1f, TODO_RF, sintonia)?;

        let grupos = if self.cinco { &RECEPCION_5 } else { &RECEPCION_2 };
        let mut mal = false;
        for g in 0..4usize {
            let atenuador_2 = grupos.atenuador_2.get(g).copied().unwrap_or(0);
            let atenuador_1 = grupos.atenuador_1.get(g).copied().unwrap_or(0);
            self.rf(0x00, 0x3ff0, grupos.ganancia.get(g).copied().unwrap_or(0))?;
            if self.cinco {
                self.rf(0x8c, 0x7f, atenuador_2)?;
                self.rf(0x8c, 0x180, atenuador_1)?;
            } else {
                self.rf(0x83, 0x1_fc00, atenuador_2)?;
                self.rf(0x83, 0x300, atenuador_1)?;
            }
            self.bb(0x8154, 1 << 8, 1);
            self.bb(0x8154, 1 << 4, 0);
            self.bb(0x8154, 0x7, g as u32);
            mal |= self.medir(Medida::Recepcion);
        }
        self.rf(0x20, 1 << 7, 0)?;
        self.bb(0x8124, 0x000f, if mal { 0 } else { 0x5 });
        Ok(mal)
    }

    /// Carga los coeficientes finales y deja el secuenciador y la radio como
    /// estaban.
    fn cerrar(&mut self, envio_mal: bool, recepcion_mal: bool) -> Result<(), Fallo> {
        let n = u32::from(self.n);
        self.bb(0x8138, TODO, if envio_mal { 0x4000_0002 } else { 0x4000_0000 });
        self.bb(0x813c, TODO, if recepcion_mal { 0x4000_0002 } else { 0x4000_0000 });
        escribir(self.r, 0x8000, 0x0e19 + (n << 4));
        self.resultado();
        escribir(self.r, 0x8008, 0);
        escribir(self.r, 0x8088, 0x8000_0000);
        poner_campo(self.r, 0x8120, 1 << 28, 0);
        poner_campo(self.r, 0x8220, 1 << 28, 0);
        poner_campo(self.r, 0x8220, 1 << 16, 0);
        self.rf(0xef, 1 << 2, 0)?;
        self.rf(0x00, 0xf_0000, 0x3)?;
        self.rf(0x05, 0x1, 1)?;
        self.rf(0x10005, 0x1, 1)
    }

    fn calibrar(&mut self) -> Result<(), Fallo> {
        let propia = u32::from(self.n) << 16;
        // El secuenciador lee de acá en qué canal está.
        poner_campo(self.r, 0x9fe4, 0x000f << propia, u32::from(self.cinco));
        poner_campo(self.r, 0x9fe4, 0x00f0 << propia, u32::from(self.ancho));

        self.bb(0x8104, 0x1, 0);
        self.bb(0x8154, 1 << 3, 0);
        self.rf(0x05, 0x1, 0)?;
        self.rf(0x10005, 0x1, 0)?;
        escribir(self.r, 0x8008, 0x0000_0080);
        escribir(self.r, 0x8088, 0x81ff_010a);

        self.reloj_de_envio();
        for intento in 1..=3u32 {
            // Cada intento prueba con un poco más de polarización.
            self.rf(0xef, TODO_RF, 0x2)?;
            self.rf(0x33, TODO_RF, u32::from(self.cinco))?;
            self.rf(0x3f, TODO_RF, intento)?;
            self.rf(0xef, TODO_RF, 0)?;
            self.rf(0x7c, 1 << 5, 1)?;
            self.radio_de_envio()?;
            if !self.fuga()? {
                break;
            }
        }
        self.envio()?;
        let envio_mal = campo(self.r, 0x8124 + (u32::from(self.n) << 8), 0x0f00) == 0;
        self.reloj_de_recepcion();
        let recepcion_mal = self.recepcion()?;
        self.cerrar(envio_mal, recepcion_mal)
    }
}

/// Calibra las dos cadenas en el canal puesto. No puede haber envíos en curso.
pub fn calibrar(r: &mut Regs<Bus>, cinco: bool, ancho: u8) -> Result<(), Fallo> {
    for n in 0..2u8 {
        let de_banda = DE_BANDA.map(|d| leer(r, d));
        let mut de_radio = [0; DE_RADIO.len()];
        for (v, dir) in de_radio.iter_mut().zip(DE_RADIO) {
            *v = rf_leer(r, CHIP, n, dir, TODO_RF)?;
        }
        for &(dir, mascara, valor) in PREPARAR {
            poner_campo(r, dir, mascara, valor);
        }
        let salio = Cadena { r: &mut *r, chip: CHIP, n, cinco, ancho }.calibrar();
        for &(dir, mascara, valor) in DEVOLVER {
            poner_campo(r, dir, mascara, valor);
        }
        for (v, dir) in de_banda.into_iter().zip(DE_BANDA) {
            escribir(r, dir, v);
        }
        for (v, dir) in de_radio.into_iter().zip(DE_RADIO) {
            rf_escribir(r, CHIP, n, dir, TODO_RF, v)?;
        }
        salio?;
    }
    r.comprobar("calibrar fase y cuadratura")
}
