//! Registros (BAR1), memoria de video (BAR0) y la programación del modo. Se
//! muestra siempre desde el comienzo de la memoria de video: las imágenes del
//! cliente viven en memoria del sistema y lo que cambia se copia.
//!
//! Nada se escribe en la gráfica hasta el primer modo: la imagen del firmware
//! queda como está.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::video::{Encendida, EstadoConector, Formato, Gama, Modo, Reanudacion, TipoConector};
use controlador::pci::Registros;
use controlador::{Causa, Con, Fallo, espera};
use pantalla::ddc::leer_edid;
use video_marco::i2c::{Lineas, Manual};
use video_marco::{Bloque, Chip, Imagen, Mapeada, Sombra, bytes_de, de_sistema, modos_virtuales};

use crate::pll::{self, Divisores, Variante};

// MMIO.
const MEMCTL: u32 = 0x2e08;
const SEQ: u32 = 0x1fc4;
const CRTC: u32 = 0x1fd4;
const EXT: u32 = 0x1fde;
const GFX: u32 = 0x1fce;
const MISC_SALIDA: u32 = 0x1fc2;
const MISC_ENTRADA: u32 = 0x1fcc;
const ESTADO: u32 = 0x1e14;
const LINEA_ACTUAL: u32 = 0x1e20;
const REVISION_SE: u32 = 0x1e24;
const DAC_INDICE: u32 = 0x3c00;
const DAC_DATO: u32 = 0x3c0a;

// Registros del DAC.
const COLOR: u32 = 0x01;
const VREF: u8 = 0x18;
const MUL: u8 = 0x19;
const RELOJ_PIXEL: u8 = 0x1a;
const ES_CTL2: u8 = 0x29;
const ES_CTL: u8 = 0x2a;
const ES_DATO: u8 = 0x2b;
const CABEZA_REMOTA: u8 = 0x30;
const PLL_ESTADO: u8 = 0x4f;

const RELOJ_APAGADO: u8 = 1 << 2;
const RELOJ_SIN_ENERGIA: u8 = 1 << 3;
const RELOJ_SELECCION: u8 = 0x03;
const RELOJ_DE_PLL: u8 = 0x01;

// Configuración PCI.
const OPCION: u32 = 0x40;
const OPCION2: u32 = 0x50;
const OPCION_SGRAM: u32 = 1 << 14;

const CRTC_CUANTOS: usize = 0x19;
const EXT_CUANTOS: usize = 7;

/// Todo lo que se toca al poner un modo, como estaba.
struct Guardado {
    crtc: [u8; CRTC_CUANTOS],
    ext: [u8; EXT_CUANTOS],
    seq: [u8; 5],
    gfx: [u8; 9],
    misc: u8,
    mul: u8,
    opcion: u32,
    opcion2: u32,
}

/// Las líneas del DDC: la salida en cero tira la línea y la entrada la suelta.
struct Ddc<'a> {
    r: &'a Registros,
    datos: u8,
    reloj: u8,
}

impl Ddc<'_> {
    fn linea(&mut self, mascara: u8, suelta: bool) {
        let v = dac_leer(self.r, ES_CTL);
        dac(self.r, ES_CTL, if suelta { v & !mascara } else { v | mascara });
        dac(self.r, ES_DATO, 0);
    }
}

impl Lineas for Ddc<'_> {
    fn reloj(&mut self, suelta: bool) {
        self.linea(self.reloj, suelta);
    }
    fn datos(&mut self, suelta: bool) {
        self.linea(self.datos, suelta);
    }
    fn lee_reloj(&mut self) -> bool {
        dac_leer(self.r, ES_DATO) & self.reloj != 0
    }
    fn lee_datos(&mut self) -> bool {
        dac_leer(self.r, ES_DATO) & self.datos != 0
    }
}

fn dac(r: &Registros, registro: u8, v: u8) {
    r.escribir8(DAC_INDICE as usize, registro);
    r.escribir8(DAC_DATO as usize, v);
}

fn dac_leer(r: &Registros, registro: u8) -> u8 {
    r.escribir8(DAC_INDICE as usize, registro);
    r.leer8(DAC_DATO as usize)
}

pub struct G200 {
    aparato: nv::Aparato,
    variante: Variante,
    /// Revisión de las G200SE; cero en las demás.
    revision_se: u32,
    r: Registros,
    video: Mapeada,
    /// Memoria de video que hay, medida en el primer modo.
    vram: usize,
    preparada: bool,
    antes: Option<Guardado>,
    modo: Option<Modo>,
    sombra: Sombra,
}

impl G200 {
    pub fn nuevo(aparato: nv::Aparato, variante: Variante) -> Result<G200, Fallo> {
        video_marco::habilitar_memoria(&aparato)?;
        let r = Registros::bar(&aparato, 1, 0x4000)?;
        let (memoria, tamano) = aparato.bar(0).con("AparatoBar de la memoria de video")?;
        let memoria = memoria.ok_or_else(|| Fallo::protocolo("el BAR 0 no es de memoria"))?;
        let tamano = usize::try_from(tamano.min(32 << 20)).map_err(|_| Fallo::protocolo("memoria de video enorme"))? & !0xfff;
        let video = Mapeada::nueva(&memoria, 0, tamano)?;
        let revision_se = if variante.se() { r.leer32(REVISION_SE as usize) } else { 0 };
        if variante.se() && (revision_se == 0 || revision_se == u32::MAX) {
            return Err(Fallo::protocolo(format!("G200SE: la revisión leída es {:#x}", revision_se)));
        }
        Ok(G200 { aparato, variante, revision_se, r, video, vram: tamano, preparada: false, antes: None, modo: None, sombra: Sombra::default() })
    }

    fn leer(&self, d: u32) -> u8 {
        self.r.leer8(d as usize)
    }

    fn escribir(&self, d: u32, v: u8) {
        self.r.escribir8(d as usize, v);
    }

    /// Un registro indexado: índice en `puerta`, dato en `puerta + 1`.
    fn idx(&self, puerta: u32, i: u8, v: u8) {
        self.escribir(puerta, i);
        self.escribir(puerta + 1, v);
    }

    fn idx_leer(&self, puerta: u32, i: u8) -> u8 {
        self.escribir(puerta, i);
        self.leer(puerta + 1)
    }

    fn dac(&self, i: u8, v: u8) {
        dac(&self.r, i, v);
    }

    fn dac_cambiar(&self, i: u8, quitar: u8, poner: u8) {
        let v = dac_leer(&self.r, i);
        self.dac(i, (v & !quitar) | poner);
    }

    fn config(&self, d: u32) -> Result<u32, Fallo> {
        Ok(self.aparato.config_leer(d, 4).con("AparatoConfigLeer")? as u32)
    }

    fn fijar_config(&self, d: u32, v: u32) -> Result<(), Fallo> {
        self.aparato.config_escribir(d, 4, u64::from(v)).con("AparatoConfigEscribir")
    }

    fn guardar(&self) -> Result<Guardado, Fallo> {
        let mut g = Guardado {
            crtc: [0; CRTC_CUANTOS],
            ext: [0; EXT_CUANTOS],
            seq: [0; 5],
            gfx: [0; 9],
            misc: self.leer(MISC_ENTRADA),
            mul: dac_leer(&self.r, MUL),
            opcion: self.config(OPCION)?,
            opcion2: self.config(OPCION2)?,
        };
        for (i, v) in (0u8..).zip(g.crtc.iter_mut()) {
            *v = self.idx_leer(CRTC, i);
        }
        for (i, v) in (0u8..).zip(g.ext.iter_mut()) {
            *v = self.idx_leer(EXT, i);
        }
        for (i, v) in (0u8..).zip(g.seq.iter_mut()) {
            *v = self.idx_leer(SEQ, i);
        }
        for (i, v) in (0u8..).zip(g.gfx.iter_mut()) {
            *v = self.idx_leer(GFX, i);
        }
        Ok(g)
    }

    /// Las opciones del chip, el DAC y lo fijo del CRTC, una vez.
    fn preparar(&mut self) -> Result<(), Fallo> {
        if self.preparada {
            return Ok(());
        }
        if self.antes.is_none() {
            self.antes = Some(self.guardar()?);
        }
        let opciones = match self.variante {
            Variante::SeA | Variante::SeB => Some((0x4004_9120 | (self.config(OPCION)? & OPCION_SGRAM), 0x8000)),
            Variante::Wb | Variante::Ew3 => Some((0x4104_9120, 0xb000)),
            Variante::Ev | Variante::Eh | Variante::Eh3 => Some((0x120, 0xb000)),
            Variante::Er => None,
        };
        if let Some((a, b)) = opciones {
            self.fijar_config(OPCION, a)?;
            self.fijar_config(OPCION2, b)?;
        }
        self.iniciar_dac();
        // Lo fijo del CRTC: planos, sin cursor de texto, imagen desde cero.
        self.idx(SEQ, 2, 0x0f);
        self.idx(SEQ, 3, 0x00);
        self.idx(SEQ, 4, 0x0e);
        for i in 10..=15 {
            self.idx(CRTC, i, 0);
        }
        let v = self.idx_leer(CRTC, 0x11) & !(0x80 | 0x20 | 0x10);
        self.idx(CRTC, 0x11, v);
        let misc = self.leer(MISC_ENTRADA) | 0x01;
        self.escribir(MISC_SALIDA, misc);
        match self.variante {
            Variante::Er => self.idx(EXT, 0x24, 0x05),
            Variante::Ew3 => self.idx(EXT, 0x34, 0x05),
            _ => {}
        }
        self.medir_vram();
        self.preparada = true;
        Ok(())
    }

    /// Los valores de arranque del DAC.
    fn iniciar_dac(&self) {
        use Variante::*;
        let (vref, reloj, misc) = match self.variante {
            SeA | SeB => (0x03, 0x01, 0x19),
            Wb | Ew3 => (0x07, 0xc9, 0x1f),
            Ev => (0x00, 0x01, 0x18),
            Eh | Eh3 => (0x00, 0xc9, 0x18),
            Er => (0x00, 0xc9, 0x1f),
        };
        for (i, v) in [(VREF, vref), (MUL, 0), (RELOJ_PIXEL, reloj), (0x1d, 0x20), (0x1e, misc), (ES_CTL, 0), (ES_DATO, 0)] {
            self.dac(i, v);
        }
        if !self.variante.se() {
            for i in 0x2c..=0x2e {
                self.dac(i, 0);
            }
        }
        self.dac(0x2f, 0x40);
        for (i, v) in (0x38u8..).zip([0x00u8, 0x93, 0x00, 0x77, 0x00, 0x00, 0x00, 0x3a]) {
            self.dac(i, v);
        }
        // Las variantes con su PLL en 0x44..0x4e no la borran.
        let sin_pll = matches!(self.variante, Wb | Ew3 | Ev | Eh | Eh3);
        for i in 0x40..=0x4f {
            if !(sin_pll && (0x44..=0x4e).contains(&i)) {
                self.dac(i, 0);
            }
        }
        if self.variante == Er {
            self.dac(0x90, 0);
        }
    }

    /// Cuánta memoria de video responde de verdad, dejando todo como estaba.
    fn medir_vram(&mut self) {
        let mut tope = self.video.largo();
        if self.variante == Variante::Ew3 && tope >= 16 << 20 {
            tope -= 4 << 20;
        }
        let leer16 = |v: &Mapeada, d: usize| {
            let mut b = [0u8; 2];
            v.leer(d, &mut b);
            b
        };
        let v = &self.video;
        let cero = leer16(v, 0);
        v.escribir(0, &[0, 0]);
        let mut d = 0x10_0000;
        while d + 0x102 <= tope {
            let (a, b) = (leer16(v, d), leer16(v, d + 0x100));
            v.escribir(d, &[0x55, 0xaa]);
            v.escribir(d + 0x100, &[0x55, 0xaa]);
            controlador::pci::dma::barrera();
            let (visto, origen) = (leer16(v, d), leer16(v, 0));
            v.escribir(d, &a);
            v.escribir(d + 0x100, &b);
            if visto != [0x55, 0xaa] || origen != [0, 0] {
                break;
            }
            d += 0x4000;
        }
        v.escribir(0, &cero);
        self.vram = d.min(tope).saturating_sub(0x1_0000);
    }

    fn maximo(&self) -> (u32, u32) {
        use Variante::*;
        match self.variante {
            SeA | SeB if self.revision_se < 2 => (1600, 1200),
            SeA | SeB if self.revision_se < 3 => (1920, 1200),
            Wb => (1280, 1024),
            _ => (2048, 2048),
        }
    }

    /// Ancho de banda de memoria en KiB/s·100, como lo acota cada variante; 0 sin tope.
    fn banda(&self) -> u64 {
        use Variante::*;
        match self.variante {
            SeA | SeB if self.revision_se < 2 => 24_400,
            SeA | SeB if self.revision_se < 3 => 30_100,
            SeA | SeB => 55_000,
            Ev => 32_700,
            Wb => 31_877,
            Eh => 37_500,
            Er => 55_000,
            Ew3 | Eh3 => 0,
        }
    }

    fn entra(&self, m: &Modo) -> Result<Divisores, Fallo> {
        let (w, h) = self.maximo();
        let no = |texto: &str| Err(Fallo::nuevo(Causa::Argumento, format!("{}×{}: {}", m.ancho, m.alto, texto)));
        if m.ancho == 0 || m.alto == 0 || m.ancho > w || m.alto > h {
            return no("pasa del tamaño que admite esta G200");
        }
        if [m.ancho, m.h_sinc_inicio, m.h_sinc_fin, m.h_total].iter().any(|v| v % 8 != 0) {
            return no("los tiempos horizontales no son múltiplos de 8");
        }
        let ordenado = m.ancho <= m.h_sinc_inicio && m.h_sinc_inicio < m.h_sinc_fin && m.h_sinc_fin <= m.h_total && m.alto <= m.v_sinc_inicio && m.v_sinc_inicio < m.v_sinc_fin && m.v_sinc_fin <= m.v_total;
        if !ordenado || m.entrelazado || m.h_total > 4096 || m.v_total > 4096 || m.h_total < 40 || m.v_total < 2 {
            return no("tiempos que el CRTC no puede dar");
        }
        let banda = self.banda();
        if banda != 0 {
            let activos = u64::from(m.ancho) * u64::from(m.alto);
            let puntos = activos.saturating_mul(u64::from(m.reloj_khz) * 1000) / (u64::from(m.h_total) * u64::from(m.v_total));
            if puntos.saturating_mul(400) / 1024 > banda * 1024 {
                return no("pide más ancho de banda de memoria del que hay");
            }
        }
        if u64::from(m.ancho) * u64::from(m.alto) * 4 > self.vram as u64 {
            return no("no cabe en la memoria de video");
        }
        match pll::calcular(self.variante, self.revision_se, m.reloj_khz) {
            Some(d) => Ok(d),
            None => no("la PLL no llega a ese reloj"),
        }
    }

    /// 32 bits por píxel.
    fn formato(&self) {
        let ext3 = self.idx_leer(EXT, 3);
        self.dac(MUL, 0x07);
        for (i, v) in (0u8..).zip([0x00u8, 0x00, 0x00, 0x00, 0x00, 0x40, 0x0d, 0x0f, 0x0f]) {
            self.idx(GFX, i, v);
        }
        self.idx(EXT, 3, (ext3 & !0x07) | 0x03);
    }

    fn tiempos(&self, m: &Modo) {
        let hdispend = m.ancho / 8 - 1;
        let hsyncstr = m.h_sinc_inicio / 8 - 1;
        let hsyncend = m.h_sinc_fin / 8 - 1;
        let mut htotal = m.h_total / 8 - 1;
        if htotal & 0x07 == 0x06 || htotal & 0x07 == 0x04 {
            htotal += 1;
        }
        let hblkstr = m.ancho / 8 - 1;
        let hblkend = htotal;
        let vdispend = m.alto - 1;
        let vsyncstr = m.v_sinc_inicio - 1;
        let vsyncend = m.v_sinc_fin - 1;
        let vtotal = m.v_total - 2;
        let vblkstr = m.alto;
        let vblkend = vtotal + 1;
        let linecomp = vdispend;

        let mut misc = self.leer(MISC_ENTRADA) & !0xc0;
        if !m.h_positivo {
            misc |= 0x40;
        }
        if !m.v_positivo {
            misc |= 0x80;
        }
        let ext1 = (((htotal - 4) & 0x100) >> 8) | ((hblkstr & 0x100) >> 7) | ((hsyncstr & 0x100) >> 6) | (hblkend & 0x40);
        let ext2 = ((vtotal & 0xc00) >> 10) | ((vdispend & 0x400) >> 8) | ((vblkstr & 0xc00) >> 7) | ((vsyncstr & 0xc00) >> 5) | ((linecomp & 0x400) >> 3);
        let c7 = ((vtotal & 0x100) >> 8)
            | ((vdispend & 0x100) >> 7)
            | ((vsyncstr & 0x100) >> 6)
            | ((vblkstr & 0x100) >> 5)
            | ((linecomp & 0x100) >> 4)
            | ((vtotal & 0x200) >> 4)
            | ((vdispend & 0x200) >> 3)
            | ((vsyncstr & 0x200) >> 2);
        // Sin la protección, los registros 0 a 7 se dejan escribir.
        let v11 = self.idx_leer(CRTC, 0x11) & !0x80;
        self.idx(CRTC, 0x11, v11);
        for (i, v) in [
            (0x00, htotal - 4),
            (0x01, hdispend),
            (0x02, hblkstr),
            (0x03, (hblkend & 0x1f) | 0x80),
            (0x04, hsyncstr),
            (0x05, ((hblkend & 0x20) << 2) | (hsyncend & 0x1f)),
            (0x06, vtotal & 0xff),
            (0x07, c7),
            (0x09, ((vblkstr & 0x200) >> 4) | ((linecomp & 0x200) >> 3)),
            (0x10, vsyncstr & 0xff),
            (0x11, (vsyncend & 0x0f) | 0x20),
            (0x12, vdispend & 0xff),
            (0x14, 0),
            (0x15, vblkstr & 0xff),
            (0x16, vblkend & 0xff),
            (0x17, 0xc3),
            (0x18, linecomp & 0xff),
        ] {
            self.idx(CRTC, i, v as u8);
        }
        self.idx(EXT, 1, ext1 as u8);
        self.idx(EXT, 2, ext2 as u8);
        self.idx(EXT, 5, 0);
        self.escribir(MISC_SALIDA, misc);

        // Bytes por línea, y la imagen desde el comienzo de la memoria.
        let paso = m.ancho >> 2;
        self.idx(CRTC, 0x13, paso as u8);
        self.idx(CRTC, 0x0c, 0);
        self.idx(CRTC, 0x0d, 0);
        // CRTCEXT0 va último: es el que hace tomar la dirección.
        let ext0 = self.idx_leer(EXT, 0) & 0x80;
        self.idx(EXT, 0, ext0 | ((paso >> 4) as u8 & 0x30));
    }

    /// Cuenta si el haz avanza, con el reloj ya puesto.
    fn barre(&self) -> bool {
        let mut base = self.leer(LINEA_ACTUAL);
        for _ in 0..30 {
            let ahora = self.leer(LINEA_ACTUAL);
            if ahora < base {
                base = 0;
            }
            if ahora.saturating_sub(base) > 2 {
                return true;
            }
            espera::pausa_us(5);
        }
        false
    }

    fn memoria_misc(&self, bits: u8) {
        let v = self.leer(MISC_ENTRADA) | bits;
        self.escribir(MISC_SALIDA, v);
    }

    /// Programa la PLL del píxel, con el orden de cada variante.
    fn reloj(&self, d: Divisores) -> Result<(), Fallo> {
        let (m, n, p) = d.bytes(self.variante, self.revision_se);
        let misc = self.leer(MISC_ENTRADA);
        self.escribir(MISC_SALIDA, misc | 0x0c);
        match self.variante {
            Variante::SeA | Variante::SeB => {
                self.dac(0x4c, m);
                self.dac(0x4d, n);
                self.dac(0x4e, p);
                if self.revision_se >= 4 {
                    self.dac(0x1a, 0x09);
                    espera::pausa_ms(20);
                    self.dac(0x1a, 0x01);
                }
            }
            Variante::Er => {
                self.dac_cambiar(RELOJ_PIXEL, 0, RELOJ_APAGADO);
                self.dac_cambiar(CABEZA_REMOTA, 0, 0x01);
                self.memoria_misc(0x0c | 0xc0);
                self.dac_cambiar(RELOJ_PIXEL, RELOJ_APAGADO, RELOJ_SIN_ENERGIA);
                espera::pausa_us(500);
                self.dac(0xb6, n);
                self.dac(0xb7, m);
                self.dac(0xb8, p);
                espera::pausa_us(50);
            }
            Variante::Ev => {
                self.dac_cambiar(RELOJ_PIXEL, 0, RELOJ_APAGADO);
                self.memoria_misc(0x0c);
                self.dac_cambiar(PLL_ESTADO, 0x40, 0);
                self.dac_cambiar(RELOJ_PIXEL, 0, RELOJ_SIN_ENERGIA);
                self.dac(0xb6, m);
                self.dac(0xb7, n);
                self.dac(0xb8, p);
                espera::pausa_us(50);
                self.dac_cambiar(RELOJ_PIXEL, RELOJ_SIN_ENERGIA, 0);
                espera::pausa_us(500);
                self.dac_cambiar(RELOJ_PIXEL, RELOJ_SELECCION, RELOJ_DE_PLL);
                self.dac_cambiar(PLL_ESTADO, 0, 0x40);
                self.memoria_misc(0x0c);
                self.dac_cambiar(RELOJ_PIXEL, RELOJ_APAGADO, 0);
            }
            Variante::Eh | Variante::Eh3 => {
                for _ in 0..=32 {
                    self.dac_cambiar(RELOJ_PIXEL, 0, RELOJ_APAGADO);
                    self.memoria_misc(0x0c);
                    self.dac_cambiar(RELOJ_PIXEL, 0, RELOJ_SIN_ENERGIA);
                    espera::pausa_us(500);
                    self.dac(0xb6, m);
                    self.dac(0xb7, n);
                    self.dac(0xb8, p);
                    espera::pausa_us(500);
                    self.dac_cambiar(RELOJ_PIXEL, RELOJ_SELECCION, RELOJ_DE_PLL);
                    self.dac_cambiar(RELOJ_PIXEL, RELOJ_APAGADO | RELOJ_SIN_ENERGIA, 0);
                    if self.barre() {
                        return Ok(());
                    }
                }
                return Err(Fallo::plazo("la PLL del píxel no se engancha"));
            }
            Variante::Wb | Variante::Ew3 => {
                let mut enganchada = false;
                for intento in 0..=32 {
                    if intento > 0 {
                        let v = self.idx_leer(CRTC, 0x1e);
                        if v < 0xff {
                            self.escribir(CRTC + 1, v + 1);
                        }
                    }
                    self.dac_cambiar(RELOJ_PIXEL, 0, RELOJ_APAGADO);
                    self.dac_cambiar(CABEZA_REMOTA, 0, 0x01);
                    self.memoria_misc(0x0c);
                    self.dac_cambiar(RELOJ_PIXEL, 0, RELOJ_SIN_ENERGIA | 0x80);
                    espera::pausa_us(500);
                    self.dac_cambiar(VREF, 0x04, 0);
                    espera::pausa_us(50);
                    self.dac(0xb6, n);
                    self.dac(0xb7, m);
                    self.dac(0xb8, p);
                    espera::pausa_us(50);
                    self.dac_cambiar(VREF, 0, 0x04);
                    espera::pausa_us(500);
                    self.dac_cambiar(RELOJ_PIXEL, RELOJ_SELECCION, RELOJ_DE_PLL);
                    self.dac_cambiar(CABEZA_REMOTA, 0x06, 0x02);
                    let s1 = self.idx_leer(SEQ, 1);
                    self.escribir(SEQ + 1, s1 & !0x08);
                    self.dac_cambiar(RELOJ_PIXEL, RELOJ_APAGADO, 0);
                    if self.barre() {
                        enganchada = true;
                        break;
                    }
                }
                self.dac_cambiar(CABEZA_REMOTA, 0x01, 0);
                if !enganchada {
                    return Err(Fallo::plazo("la PLL del píxel no se engancha"));
                }
            }
        }
        Ok(())
    }

    fn prioridad(&self, m: &Modo) {
        use Variante::*;
        match self.variante {
            SeA | SeB => {
                let nivel = if self.revision_se >= 4 {
                    0
                } else if self.revision_se >= 2 {
                    match u64::from(m.reloj_khz) * 32 / 1000 {
                        mb if mb > 3100 => 0,
                        mb if mb > 2600 => 1,
                        mb if mb > 1900 => 2,
                        mb if mb > 1160 => 3,
                        mb if mb > 440 => 4,
                        _ => 5,
                    }
                } else if self.revision_se >= 1 {
                    3
                } else {
                    4
                };
                self.idx(EXT, 0x06, nivel);
            }
            Ev => self.idx(EXT, 0x06, 0),
            Er => {
                let memctl = self.r.leer32(MEMCTL as usize);
                self.r.escribir32(MEMCTL as usize, memctl | 0x0020_0000);
                espera::pausa_us(1000);
                self.r.escribir32(MEMCTL as usize, memctl & !0x0020_0000);
            }
            _ => {}
        }
    }

    fn paleta(&self, gama: Option<&Gama>) {
        self.escribir(DAC_INDICE, 0);
        for i in 0..256usize {
            let lineal = i as u8;
            let de = |v: &Vec<u16>| v.get(i).map_or(lineal, |x| (x >> 8) as u8);
            let color = match gama {
                Some(g) => [de(&g.rojo), de(&g.verde), de(&g.azul)],
                None => [lineal; 3],
            };
            for c in color {
                self.escribir(DAC_INDICE + COLOR, c);
            }
        }
    }

    /// Espera un blanqueo vertical y que el motor esté quieto.
    fn esperar_quieta(&self) {
        let _ = espera::hasta(100_000, || self.r.leer32(ESTADO as usize) & 0x08 == 0);
        let _ = espera::hasta(100_000, || self.r.leer32(ESTADO as usize) & 0x08 != 0);
        let _ = espera::hasta(1_000_000, || self.leer(ESTADO + 2) & 0x01 == 0);
    }

    fn pantalla(&self, encendida: bool) {
        let s0 = self.idx_leer(SEQ, 0);
        self.escribir(SEQ + 1, if encendida { s0 | 0x03 } else { s0 & !0x02 });
        self.esperar_quieta();
        let ext1 = self.idx_leer(EXT, 1);
        self.escribir(EXT + 1, if encendida { ext1 & !0x30 } else { ext1 | 0x30 });
    }

    fn copiar(&mut self, imagen: &Imagen) {
        let Some(m) = self.modo else { return };
        let (linea, video) = (m.ancho as usize * 4, &self.video);
        self.sombra.cambios(imagen, m.ancho, m.alto, |y, puntos| video.escribir(y as usize * linea, bytes_de(puntos)));
    }

    fn exigir(conector: u32) -> Result<(), Fallo> {
        if conector == 0 { Ok(()) } else { Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector))) }
    }

    fn leer_monitor(&mut self) -> Result<Vec<u8>, Fallo> {
        let (datos, reloj) = self.variante.lineas_ddc();
        // El DDC usa registros del DAC que se dejan como estaban.
        let antes = [ES_CTL2, ES_CTL, ES_DATO].map(|i| dac_leer(&self.r, i));
        dac(&self.r, ES_CTL2, 1);
        dac(&self.r, ES_DATO, 0xff);
        dac(&self.r, ES_CTL, 0);
        let leido = leer_edid(&mut Manual(Ddc { r: &self.r, datos, reloj }));
        for (i, v) in [ES_CTL2, ES_DATO, ES_CTL].into_iter().zip([antes[0], antes[2], antes[1]]) {
            dac(&self.r, i, v);
        }
        leido
    }
}

impl Chip for G200 {
    fn nombre(&self) -> String {
        format!("Matrox G200 ({:?})", self.variante)
    }

    fn describir(&self, texto: &mut String) {
        texto.push_str(&format!("revisión SE {}; {} bytes de video; modo {:?}\n", self.revision_se, self.vram, self.modo.map(|m| (m.ancho, m.alto))));
    }

    fn gama_entradas(&self) -> u32 {
        256
    }

    fn memoria_propia(&self) -> bool {
        false
    }

    fn reservar(&mut self, _forma: Option<(u32, u32, u32, Formato)>, bytes: u64) -> Result<Bloque, Fallo> {
        de_sistema(bytes)
    }

    fn soltar(&mut self, _bloque: &Bloque) {}

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        // La consola remota del servidor mira la imagen aunque no haya monitor.
        Ok(alloc::vec![EstadoConector { id: 0, tipo: TipoConector::Vga, conectado: true, rama: None, brillo: false }])
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        G200::exigir(conector)?;
        self.leer_monitor()
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        G200::exigir(conector)?;
        if self.leer_monitor().is_ok() {
            return Ok(None);
        }
        let lista = modos_virtuales(self.maximo(), self.vram as u64, Some((1024, 768)));
        Ok(Some(lista.into_iter().filter(|m| self.entra(m).is_ok()).collect()))
    }

    fn firmware(&self) -> Vec<Encendida> {
        Vec::new()
    }

    fn comprobar(&self, conector: u32, modo: &Modo, _imagen: &Imagen) -> Result<(), Fallo> {
        G200::exigir(conector)?;
        self.entra(modo).map(|_| ())
    }

    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        G200::exigir(conector)?;
        let divisores = self.entra(modo)?;
        self.preparar()?;
        // Con la memoria ya medida puede no caber.
        self.entra(modo)?;
        self.pantalla(false);
        self.formato();
        self.tiempos(modo);
        self.reloj(divisores)?;
        self.prioridad(modo);
        self.paleta(None);
        self.modo = Some(*modo);
        self.sombra.olvidar();
        self.copiar(imagen);
        self.pantalla(true);
        Ok(())
    }

    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        G200::exigir(conector)?;
        self.copiar(imagen);
        Ok(())
    }

    fn apagar(&mut self, conector: u32) -> Result<(), Fallo> {
        G200::exigir(conector)?;
        if self.preparada {
            self.pantalla(false);
        }
        self.modo = None;
        Ok(())
    }

    fn gama(&mut self, conector: u32, gama: Option<&Gama>) -> Result<(), Fallo> {
        G200::exigir(conector)?;
        if !self.preparada {
            return Err(Fallo::nuevo(Causa::Argumento, "la gama se pone con la pantalla encendida"));
        }
        self.paleta(gama);
        Ok(())
    }

    fn necesita_repaso(&self) -> bool {
        true
    }

    fn repasar(&mut self, _conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        self.copiar(imagen);
        Ok(())
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        let Some(g) = &self.antes else { return fallos };
        let v11 = self.idx_leer(CRTC, 0x11) & !0x80;
        self.idx(CRTC, 0x11, v11);
        for (i, &v) in (0u8..).zip(g.crtc.iter()) {
            if i != 0x11 {
                self.idx(CRTC, i, v);
            }
        }
        self.idx(CRTC, 0x11, g.crtc[0x11]);
        for (i, &v) in (0u8..).zip(g.seq.iter()) {
            self.idx(SEQ, i, v);
        }
        for (i, &v) in (0u8..).zip(g.gfx.iter()) {
            self.idx(GFX, i, v);
        }
        for (i, &v) in (0u8..).zip(g.ext.iter()).skip(1) {
            self.idx(EXT, i, v);
        }
        self.idx(EXT, 0, g.ext[0]);
        self.dac(MUL, g.mul);
        // Los relojes fijos de VGA los elige `misc`; la PLL del firmware no se reescribe.
        self.escribir(MISC_SALIDA, g.misc);
        for (d, v) in [(OPCION, g.opcion), (OPCION2, g.opcion2)] {
            if let Err(f) = self.fijar_config(d, v) {
                fallos.push(f);
            }
        }
        self.preparada = false;
        self.modo = None;
        fallos
    }

    fn ausente(&self) -> bool {
        self.r.ausente(ESTADO as usize)
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        video_marco::habilitar_memoria(&self.aparato)?;
        self.preparada = false;
        self.modo = None;
        self.sombra.olvidar();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("la G200 se volverá a programar")] })
    }
}
