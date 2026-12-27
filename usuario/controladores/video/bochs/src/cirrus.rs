//! La Cirrus Logic GD5446 (la de QEMU y Xen, y la tarjeta real). La pantalla lee
//! su memoria de video, con un paso de 4088 bytes como mucho: las imágenes van
//! en memoria del sistema y se copian (a 16 bits si no caben a 32).
//!
//! Los registros son los de VGA más las extensiones de Cirrus, por el BAR 1
//! (desplazamiento = puerto - 0x3c0) o, sin él, por los puertos 0x3c0..0x3df.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::acpi::PuertosEs;
use controlador::familias::video::{Encendida, EstadoConector, Formato, Modo, Reanudacion};
use controlador::pci::Registros;
use controlador::{Causa, Fallo};
use video_marco::{Bloque, Chip, Imagen, Vram, conector_virtual, de_sistema, encendida_virtual, modos_virtuales};

/// Desplazamientos desde 0x3c0.
const MISC_LEER: u16 = 0x0c;
const MASCARA_DAC: u16 = 0x06;
const SECUENCIADOR: u16 = 0x04;
const GRAFICOS: u16 = 0x0e;
const CRTC: u16 = 0x14;

/// Secuenciador: modo extendido.
const SR_DESBLOQUEO: u8 = 0x06;
const SR_FORMATO: u8 = 0x07;
/// CRTC.
const CR_FIN_SINC_V: u8 = 0x11;
const CR_DESPLAZAMIENTO: u8 = 0x13;
const CR_EXT_1A: u8 = 0x1a;
const CR_EXT_1B: u8 = 0x1b;
const CR_EXT_1D: u8 = 0x1d;
/// Registros del CRTC que un modo toca.
const CR_SALVADOS: [u8; 16] = [0x00, 0x01, 0x04, 0x05, 0x06, 0x07, 0x09, 0x0c, 0x0d, 0x11, 0x12, 0x13, 0x17, 0x1a, 0x1b, 0x1d];

/// El paso más largo que admite el CRTC.
const PASO_MAXIMO: u32 = 0x1ff << 3;
const MEGA: u64 = 1 << 20;

/// Subsistema de QEMU y fabricante de Xen: en ellos el reloj de píxel no existe.
const SUBSISTEMA_QEMU: (u16, u16) = (0x1af4, 0x1100);
const FABRICANTE_XEN: u16 = 0x5853;

enum Acceso {
    Mmio(Registros),
    Puertos(Box<dyn PuertosEs>),
}

impl Acceso {
    fn leer(&self, d: u16) -> u8 {
        match self {
            Acceso::Mmio(r) => r.leer8(usize::from(d)),
            Acceso::Puertos(p) => p.leer8(d).unwrap_or(0xff),
        }
    }

    fn escribir(&self, d: u16, v: u8) {
        match self {
            Acceso::Mmio(r) => r.escribir8(usize::from(d), v),
            Acceso::Puertos(p) => {
                let _ = p.escribir8(d, v);
            }
        }
    }

    fn indexado(&self, puerto: u16, indice: u8) -> u8 {
        self.escribir(puerto, indice);
        self.leer(puerto + 1)
    }

    fn poner(&self, puerto: u16, indice: u8, valor: u8) {
        self.escribir(puerto, indice);
        self.escribir(puerto + 1, valor);
    }

    /// El DAC oculto aparece tras leer cuatro veces la máscara.
    fn dac_oculto_leer(&self) -> u8 {
        for _ in 0..4 {
            self.leer(MASCARA_DAC);
        }
        self.leer(MASCARA_DAC)
    }

    fn dac_oculto(&self, v: u8) {
        for _ in 0..4 {
            self.leer(MASCARA_DAC);
        }
        self.escribir(MASCARA_DAC, v);
    }
}

struct Salvado {
    crtc: [u8; CR_SALVADOS.len()],
    sr07: u8,
    gr05: u8,
    gr06: u8,
    dac: u8,
}

pub struct Cirrus {
    acceso: Acceso,
    vram: Vram,
    pantalla: video_marco::Mapeada,
    antes: Salvado,
    emulada: bool,
    /// Lo que dejó el firmware: ancho y alto.
    firmware: (u32, u32),
    /// Bits por píxel del modo de ahora (0: el del firmware).
    bpp: u32,
    modo: (u32, u32),
    _aparato: nv::Aparato,
}

/// Cuántos megabytes tiene de verdad: en cada uno se escribe, se lee y se
/// repone; una tarjeta más chica repite la memoria o no la guarda.
fn medir(mapa: &video_marco::Mapeada) -> u64 {
    let mut megas = 1;
    for n in 1..(mapa.largo() as u64 / MEGA) {
        let d = (n * MEGA) as usize;
        let (mut cero, mut ahi) = ([0u8; 4], [0u8; 4]);
        mapa.leer(0, &mut cero);
        mapa.leer(d, &mut ahi);
        let marca = [!cero[0], 0x5a, n as u8, 0xa5];
        mapa.escribir(d, &marca);
        let (mut visto, mut primero) = ([0u8; 4], [0u8; 4]);
        mapa.leer(d, &mut visto);
        mapa.leer(0, &mut primero);
        mapa.escribir(d, &ahi);
        if visto != marca || primero != cero {
            break;
        }
        megas = n + 1;
    }
    megas * MEGA
}

impl Cirrus {
    pub fn nueva(aparato: nv::Aparato, recursos: &[(String, nv::Recurso)]) -> Result<Cirrus, Fallo> {
        let subsistema = aparato.config_leer(0x2c, 4).map_err(|e| Fallo::sistema("AparatoConfigLeer(subsistema)", e))? as u32;
        let par = (subsistema as u16, (subsistema >> 16) as u16);
        let emulada = par == SUBSISTEMA_QEMU || par.0 == FABRICANTE_XEN;
        let acceso = match Registros::bar(&aparato, 1, 0x1000) {
            Ok(r) => Acceso::Mmio(r),
            Err(sin_bar) => Acceso::Puertos(
                video_marco::puertos::fijos(recursos, 0x3c0, 0x20).map_err(|f| f.en(&format!("sin BAR 1 de registros ({})", sin_bar)))?,
            ),
        };
        if acceso.leer(MISC_LEER) == 0xff {
            return Err(Fallo::protocolo("la Cirrus no contesta (salida miscelánea 0xff)"));
        }
        acceso.poner(SECUENCIADOR, SR_DESBLOQUEO, 0x12);
        let mut crtc = [0u8; CR_SALVADOS.len()];
        for (v, i) in crtc.iter_mut().zip(CR_SALVADOS) {
            *v = acceso.indexado(CRTC, i);
        }
        let antes = Salvado {
            crtc,
            sr07: acceso.indexado(SECUENCIADOR, SR_FORMATO),
            gr05: acceso.indexado(GRAFICOS, 0x05),
            gr06: acceso.indexado(GRAFICOS, 0x06),
            dac: acceso.dac_oculto_leer(),
        };
        let ancho = (u32::from(acceso.indexado(CRTC, 0x01)) + 1) * 8;
        let desborde = u32::from(acceso.indexado(CRTC, 0x07));
        let alto = u32::from(acceso.indexado(CRTC, 0x12)) + ((desborde & 0x02) << 7) + ((desborde & 0x40) << 3) + 1;
        let (memoria, tamano) = aparato.bar(0).map_err(|e| Fallo::sistema("AparatoBar(0)", e))?;
        let memoria = memoria.ok_or_else(|| Fallo::protocolo("el BAR 0 no es de memoria"))?;
        let pantalla = video_marco::Mapeada::nueva(&memoria, 0, tamano.min(4 * MEGA) as usize)?;
        let total = medir(&pantalla);
        // Todo búfer es del sistema: la memoria de video es solo la pantalla.
        let vram = Vram::de(memoria, total, total);
        Ok(Cirrus { acceso, vram, pantalla, antes, emulada, firmware: (ancho, alto), bpp: 0, modo: (ancho, alto), _aparato: aparato })
    }

    fn exigir(conector: u32) -> Result<(), Fallo> {
        if conector == 0 { Ok(()) } else { Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector))) }
    }

    /// 32 bits si la línea cabe en el paso; si no, 16.
    fn bpp_de(&self, ancho: u32, alto: u32) -> Result<u32, Fallo> {
        for bpp in [32, 16] {
            let paso = ancho.saturating_mul(bpp / 8).next_multiple_of(8);
            if paso <= PASO_MAXIMO && u64::from(paso) * u64::from(alto) <= self.vram.total() {
                return Ok(bpp);
            }
        }
        Err(Fallo::nuevo(Causa::Argumento, format!("{}×{} no cabe en {} bytes de la Cirrus", ancho, alto, self.vram.total())))
    }

    fn programar(&self, modo: &Modo, bpp: u32) {
        let a = &self.acceso;
        let htotal = (modo.h_total / 8).saturating_sub(5);
        let hfin_vista = (modo.ancho / 8).saturating_sub(1);
        let hinicio = modo.h_sinc_inicio / 8 + 1;
        let hfin = modo.h_sinc_fin / 8 + 1;
        let vtotal = modo.v_total.saturating_sub(2);
        let vvista = modo.alto.saturating_sub(1);
        a.poner(CRTC, CR_FIN_SINC_V, 0x20);
        a.poner(CRTC, 0x00, htotal as u8);
        a.poner(CRTC, 0x01, hfin_vista as u8);
        a.poner(CRTC, 0x04, hinicio as u8);
        a.poner(CRTC, 0x05, hfin as u8);
        a.poner(CRTC, 0x06, vtotal as u8);
        a.poner(CRTC, 0x12, vvista as u8);
        a.poner(CRTC, 0x09, if modo.alto & 512 != 0 { 0x60 } else { 0x40 });
        let bit = |v: u32, mascara: u32, sale: u8| if v & mascara != 0 { sale } else { 0 };
        a.poner(
            CRTC,
            0x07,
            0x10 | bit(vtotal, 0x100, 0x01)
                | bit(vvista, 0x100, 0x02)
                | bit(modo.alto, 0x100, 0x08)
                | bit(vtotal, 0x200, 0x20)
                | bit(vvista, 0x200, 0x40),
        );
        let t = htotal + 5;
        a.poner(CRTC, CR_EXT_1A, bit(t, 0x40, 0x10) | bit(t, 0x80, 0x20) | bit(vtotal, 0x100, 0x40) | bit(vtotal, 0x200, 0x80));
        a.poner(CRTC, 0x17, 0x03);
        let paso = (modo.ancho * bpp / 8).next_multiple_of(8);
        a.poner(CRTC, CR_DESPLAZAMIENTO, (paso / 8) as u8);
        a.poner(CRTC, CR_EXT_1B, 0x22 | ((paso >> 7) as u8 & 0x10) | ((paso >> 6) as u8 & 0x40));
        a.poner(CRTC, 0x0c, 0);
        a.poner(CRTC, 0x0d, 0);
        a.poner(CRTC, CR_EXT_1D, a.indexado(CRTC, CR_EXT_1D) & 0x7f);
        let sr07 = a.indexado(SECUENCIADOR, SR_FORMATO) & 0xe0;
        let (sr07, dac) = if bpp == 32 { (sr07 | 0x19, 0xc5) } else { (sr07 | 0x17, 0xc1) };
        a.poner(SECUENCIADOR, SR_FORMATO, sr07);
        a.poner(GRAFICOS, 0x05, 0x40);
        a.poner(GRAFICOS, 0x06, 0x01);
        a.dac_oculto(dac);
    }

    fn copiar(&self, imagen: &Imagen) {
        let (ancho, alto) = self.modo;
        let bpp = if self.bpp == 0 { 32 } else { self.bpp };
        let paso = (ancho * bpp / 8).next_multiple_of(8) as usize;
        let mut linea = alloc::vec![0u8; paso];
        for y in 0..alto.min(imagen.alto) {
            let origen = imagen.cpu + y as usize * imagen.paso as usize;
            for x in 0..ancho.min(imagen.ancho) as usize {
                // SEGURIDAD: `x` e `y` caen dentro de la imagen, mapeada entera.
                // Quien la dibuja puede estar escribiendo: se lee una vez.
                let p = unsafe { ((origen + x * 4) as *const u32).read_volatile() };
                if bpp == 32 {
                    linea[x * 4..x * 4 + 4].copy_from_slice(&p.to_le_bytes());
                } else {
                    let c = (((p >> 19) & 0x1f) << 11 | ((p >> 10) & 0x3f) << 5 | ((p >> 3) & 0x1f)) as u16;
                    linea[x * 2..x * 2 + 2].copy_from_slice(&c.to_le_bytes());
                }
            }
            self.pantalla.escribir(y as usize * paso, &linea);
        }
    }
}

impl Chip for Cirrus {
    fn nombre(&self) -> String {
        String::from(if self.emulada { "Cirrus GD5446 (emulada)" } else { "Cirrus Logic GD5446" })
    }

    fn describir(&self, texto: &mut String) {
        texto.push_str(&format!(
            "{} bytes de memoria de video; modo {}×{}, {} bits (0: el del firmware)\n",
            self.vram.total(),
            self.modo.0,
            self.modo.1,
            self.bpp
        ));
    }

    fn memoria_propia(&self) -> bool {
        false
    }

    fn reservar(&mut self, _forma: Option<(u32, u32, u32, Formato)>, bytes: u64) -> Result<Bloque, Fallo> {
        de_sistema(bytes)
    }

    fn soltar(&mut self, _bloque: &Bloque) {}

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        Ok(alloc::vec![conector_virtual(0, true)])
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        Cirrus::exigir(conector)?;
        if !self.emulada {
            return Ok(Some(alloc::vec![video_marco::modo_virtual(self.firmware.0, self.firmware.1, true)]));
        }
        let mut modos = modos_virtuales((1280, 1024), u64::MAX, None);
        modos.retain(|m| m.ancho % 8 == 0 && self.bpp_de(m.ancho, m.alto).is_ok());
        Ok(Some(modos))
    }

    fn firmware(&self) -> Vec<Encendida> {
        alloc::vec![encendida_virtual(0, self.firmware.0, self.firmware.1)]
    }

    fn comprobar(&self, conector: u32, modo: &Modo, _imagen: &Imagen) -> Result<(), Fallo> {
        Cirrus::exigir(conector)?;
        if !self.emulada && (modo.ancho, modo.alto) != self.firmware {
            return Err(Fallo::no_soportado("cambiar el modo de una Cirrus real: su reloj de píxel no está escrito"));
        }
        if modo.ancho % 8 != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la anchura {} no es múltiplo de 8", modo.ancho)));
        }
        self.bpp_de(modo.ancho, modo.alto).map(drop)
    }

    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.comprobar(conector, modo, imagen)?;
        // La real conserva el modo del firmware; la emulada toma el pedido.
        if self.emulada {
            let bpp = self.bpp_de(modo.ancho, modo.alto)?;
            self.programar(modo, bpp);
            self.bpp = bpp;
            self.modo = (modo.ancho, modo.alto);
        } else if self.antes.sr07 & 0x1f != 0x19 {
            return Err(Fallo::no_soportado("mostrar en una Cirrus real que el firmware no dejó en 32 bits"));
        }
        self.copiar(imagen);
        Ok(())
    }

    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        Cirrus::exigir(conector)?;
        self.copiar(imagen);
        Ok(())
    }

    fn apagar(&mut self, conector: u32) -> Result<(), Fallo> {
        Cirrus::exigir(conector)?;
        // Secuenciador 1, bit 5: pantalla en blanco.
        self.acceso.poner(SECUENCIADOR, 0x01, self.acceso.indexado(SECUENCIADOR, 0x01) | 0x20);
        Ok(())
    }

    fn necesita_repaso(&self) -> bool {
        true
    }

    fn repasar(&mut self, _conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        self.acceso.poner(SECUENCIADOR, 0x01, self.acceso.indexado(SECUENCIADOR, 0x01) & !0x20);
        self.copiar(imagen);
        Ok(())
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        let a = &self.acceso;
        a.poner(SECUENCIADOR, 0x01, a.indexado(SECUENCIADOR, 0x01) & !0x20);
        a.poner(CRTC, CR_FIN_SINC_V, 0x20);
        for (v, i) in self.antes.crtc.iter().zip(CR_SALVADOS) {
            if i != CR_FIN_SINC_V {
                a.poner(CRTC, i, *v);
            }
        }
        // El bit 7 de CR11 protege los primeros registros: va al final.
        for (v, i) in self.antes.crtc.iter().zip(CR_SALVADOS) {
            if i == CR_FIN_SINC_V {
                a.poner(CRTC, i, *v);
            }
        }
        a.poner(SECUENCIADOR, SR_FORMATO, self.antes.sr07);
        a.poner(GRAFICOS, 0x05, self.antes.gr05);
        a.poner(GRAFICOS, 0x06, self.antes.gr06);
        a.dac_oculto(self.antes.dac);
        self.bpp = 0;
        self.modo = self.firmware;
        Vec::new()
    }

    fn ausente(&self) -> bool {
        self.acceso.leer(MISC_LEER) == 0xff
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.acceso.poner(SECUENCIADOR, SR_DESBLOQUEO, 0x12);
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("la Cirrus se volverá a programar")] })
    }
}
