//! Los registros VGA extendidos (por MMIO desde la AST2500, por puertos antes),
//! el modo, el puntero y el DDC. La gráfica tiene que venir iniciada por su
//! firmware: arrancarla en frío no está escrito.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::acpi::PuertosEs;
use controlador::familias::video::{Encendida, EstadoConector, Formato, Gama, Modo, Reanudacion, TipoConector};
use controlador::pci::Registros;
use controlador::{Causa, Con, Fallo, espera};
use pantalla::ddc::leer_edid;
use video_marco::i2c::{Lineas, Manual};
use video_marco::{Bloque, Chip, Imagen, Mapeada, Vram, modos_virtuales};

use crate::tablas::{self, MODOS, Modo as Fila};

// Puertos VGA, contados desde 0x380.
const ATRIBUTOS: u16 = 0x40;
const MISC_ESCRIBIR: u16 = 0x42;
const HABILITAR: u16 = 0x43;
const SEQ: u16 = 0x44;
const PALETA_INDICE: u16 = 0x48;
const PALETA_DATO: u16 = 0x49;
const MISC_LEER: u16 = 0x4c;
const GR: u16 = 0x4e;
const CRTC: u16 = 0x54;
const ESTADO: u16 = 0x5a;

/// Lo que abre los registros extendidos.
const LLAVE: u8 = 0xa8;

const CURSOR_LADO: u32 = 64;
/// La imagen ARGB4444 de 64×64 y 32 bytes de firma.
const CURSOR_BYTES: usize = 64 * 64 * 2 + 32;
/// Lo que se reserva al final de la memoria para el puntero.
const CURSOR_RESERVA: u64 = 0x3000;

enum Acceso {
    Mmio(Registros),
    Puertos(Box<dyn PuertosEs>),
}

impl Acceso {
    fn leer(&self, p: u16) -> u8 {
        match self {
            Acceso::Mmio(m) => m.leer8(0x380 + usize::from(p)),
            Acceso::Puertos(e) => e.leer8(p).unwrap_or(u8::MAX),
        }
    }

    fn escribir(&self, p: u16, v: u8) {
        match self {
            Acceso::Mmio(m) => m.escribir8(0x380 + usize::from(p), v),
            // Los puertos ya están habilitados: no pueden fallar.
            Acceso::Puertos(e) => {
                let _ = e.escribir8(p, v);
            }
        }
    }

    fn idx(&self, p: u16, i: u8, v: u8) {
        self.escribir(p, i);
        self.escribir(p + 1, v);
    }

    fn idx_leer(&self, p: u16, i: u8) -> u8 {
        self.escribir(p, i);
        self.leer(p + 1)
    }

    /// Conserva los bits de `conservar` y pone `v`.
    fn cambiar(&self, i: u8, conservar: u8, v: u8) {
        let antes = self.idx_leer(CRTC, i);
        self.idx(CRTC, i, (antes & conservar) | v);
    }
}

/// CRB7: bit 0 tira el reloj y 4 lo lee; bit 2 tira los datos y 5 los lee.
struct Ddc<'a>(&'a Acceso);

impl Ddc<'_> {
    fn lee(&self, bit: u8) -> bool {
        // Se exige la misma lectura cinco veces seguidas.
        let mut valor = self.0.idx_leer(CRTC, 0xb7) & bit;
        let mut iguales = 0;
        for _ in 0..1000 {
            let otra = self.0.idx_leer(CRTC, 0xb7) & bit;
            if otra == valor {
                iguales += 1;
                if iguales >= 5 {
                    break;
                }
            } else {
                iguales = 0;
                valor = otra;
            }
        }
        valor != 0
    }
}

impl Lineas for Ddc<'_> {
    fn reloj(&mut self, suelta: bool) {
        self.0.cambiar(0xb7, 0xf4, u8::from(!suelta));
    }
    fn datos(&mut self, suelta: bool) {
        self.0.cambiar(0xb7, 0xf1, u8::from(!suelta) << 2);
    }
    fn lee_reloj(&mut self) -> bool {
        self.lee(0x10)
    }
    fn lee_datos(&mut self) -> bool {
        self.lee(0x20)
    }
}

/// Lo que se restaura al soltar la gráfica.
struct Guardado {
    crtc: Vec<(u8, u8)>,
    seq: [u8; 5],
    gr: [u8; 9],
    misc: u8,
}

/// Todos los registros del CRTC que un modo toca.
const TOCADOS: &[u8] = &[
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x8c, 0x8d, 0x8e, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0xa0, 0xa3, 0xa6, 0xa7, 0xa8, 0xac, 0xad, 0xae, 0xaf, 0xb0, 0xb6, 0xbb, 0xc0, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xcb, 0xfc,
];

pub struct Ast {
    aparato: nv::Aparato,
    acceso: Acceso,
    generacion: u8,
    revision: u8,
    ancha: bool,
    vram: Vram,
    cursor: Mapeada,
    cursor_en: u64,
    /// Tamaño de la forma del puntero y su punto activo.
    forma: Option<((u32, u32), (u32, u32))>,
    antes: Option<Guardado>,
    modo: Option<(u32, u32)>,
}

impl Ast {
    pub fn nuevo(aparato: nv::Aparato) -> Result<Ast, Fallo> {
        let (_, _, revision) = video_marco::identidad_pci(&aparato)?;
        video_marco::habilitar_memoria(&aparato)?;
        let generacion = match revision {
            0x50.. => 7,
            0x40.. => 6,
            0x30.. => 5,
            0x20.. => 4,
            // La 2 y la 3 no se distinguen sin el puente a la memoria del chip.
            0x10.. => 2,
            _ => 1,
        };
        let acceso = if generacion >= 6 {
            Acceso::Mmio(Registros::bar(&aparato, 1, 0x400)?)
        } else {
            Acceso::Puertos(comun_buses::puertos::de_bar(&aparato, 2, 0x80)?)
        };
        if acceso.leer(HABILITAR) & 1 == 0 {
            return Err(Fallo::nuevo(Causa::NoSoportado, "la gráfica ASPEED no viene iniciada (VGA apagada): arrancarla en frío no está escrito"));
        }
        acceso.idx(CRTC, 0x80, LLAVE);

        let mut total: u64 = 8 << 20 << (acceso.idx_leer(CRTC, 0xaa) & 3);
        total -= match acceso.idx_leer(CRTC, 0x99) & 3 {
            1 => 1 << 20,
            2 => 2 << 20,
            3 => 4 << 20,
            _ => 0,
        };
        let ancha = generacion >= 2 && {
            let d0 = acceso.idx_leer(CRTC, 0xd0);
            d0 & 0x80 == 0 || d0 & 0x01 != 0 || generacion == 7
        };
        let (memoria, tamano) = aparato.bar(0).con("AparatoBar de la memoria de video")?;
        let memoria = memoria.ok_or_else(|| Fallo::protocolo("el BAR 0 no es de memoria"))?;
        let total = total.min(tamano) & !0xfff;
        if total <= CURSOR_RESERVA {
            return Err(Fallo::protocolo(format!("{} bytes de memoria de video", total)));
        }
        let cursor_en = total - CURSOR_RESERVA;
        let cursor = Mapeada::nueva(&memoria, cursor_en, CURSOR_RESERVA as usize)?;
        let vram = Vram::de_bar(&aparato, 0, cursor_en, 0)?;
        Ok(Ast { aparato, acceso, generacion, revision, ancha, vram, cursor, cursor_en, forma: None, antes: None, modo: None })
    }

    fn fila(&self, modo: &Modo) -> Result<&'static Fila, Fallo> {
        let grande = modo.ancho == 1920 && self.generacion < 4;
        let fila = MODOS.iter().find(|f| (f.ancho, f.alto) == (modo.ancho, modo.alto));
        match fila {
            Some(f) if (!f.ancha || self.ancha) && !grande => Ok(f),
            _ => Err(Fallo::nuevo(Causa::Argumento, format!("la ASPEED no conoce {}×{}", modo.ancho, modo.alto))),
        }
    }

    fn modo_de(&self, f: &Fila) -> Modo {
        let h_sinc = f.ancho + f.borde + f.h_frente;
        let v_sinc = f.alto + f.borde + f.v_frente;
        Modo {
            ancho: f.ancho,
            alto: f.alto,
            reloj_khz: f.reloj_khz,
            h_total: f.h_total,
            h_sinc_inicio: h_sinc,
            h_sinc_fin: h_sinc + f.h_pulso,
            v_total: f.v_total,
            v_sinc_inicio: v_sinc,
            v_sinc_fin: v_sinc + f.v_pulso,
            h_positivo: f.h_positivo,
            v_positivo: f.v_positivo,
            entrelazado: false,
            vic: 0,
            preferido: (f.ancho, f.alto) == (1024, 768),
        }
    }

    fn guardar(&self) -> Guardado {
        let a = &self.acceso;
        let mut g = Guardado { crtc: TOCADOS.iter().map(|&i| (i, a.idx_leer(CRTC, i))).collect(), seq: [0; 5], gr: [0; 9], misc: a.leer(MISC_LEER) };
        for (i, v) in (0u8..).zip(g.seq.iter_mut()) {
            *v = a.idx_leer(SEQ, i);
        }
        for (i, v) in (0u8..).zip(g.gr.iter_mut()) {
            *v = a.idx_leer(GR, i);
        }
        g
    }

    /// Los registros que la consola remota lee para saber qué modo hay.
    fn anunciar(&self, f: &Fila) {
        let a = &self.acceso;
        a.idx(CRTC, 0x8c, 4 << 4);
        a.idx(CRTC, 0x8d, f.refresco);
        a.idx(CRTC, 0x8e, f.numero);
        a.idx(CRTC, 0x91, 0x00);
        if f.nuevo {
            a.idx(CRTC, 0x91, 0xa8);
            a.idx(CRTC, 0x92, 32);
            a.idx(CRTC, 0x93, (f.reloj_khz / 1000) as u8);
            a.idx(CRTC, 0x94, f.ancho as u8);
            a.idx(CRTC, 0x95, (f.ancho >> 8) as u8);
            a.idx(CRTC, 0x96, f.alto as u8);
            a.idx(CRTC, 0x97, (f.alto >> 8) as u8);
        }
    }

    fn vga(&self) {
        let a = &self.acceso;
        a.escribir(MISC_ESCRIBIR, tablas::MISC);
        a.idx(SEQ, 0x00, 0x03);
        let s1 = a.idx_leer(SEQ, 0x01) & 0x20;
        a.idx(SEQ, 0x01, s1 | tablas::SEQ[0]);
        for (i, v) in (2u8..).zip(tablas::SEQ.into_iter().skip(1)) {
            a.idx(SEQ, i, v);
        }
        let _ = a.leer(ESTADO);
        for (i, v) in (0u8..).zip(tablas::AR) {
            a.escribir(ATRIBUTOS, i);
            a.escribir(ATRIBUTOS, v);
        }
        a.escribir(ATRIBUTOS, 0x14);
        a.escribir(ATRIBUTOS, 0x00);
        let _ = a.leer(ESTADO);
        a.escribir(ATRIBUTOS, 0x20);
        for (i, v) in (0u8..).zip(tablas::GR) {
            a.idx(GR, i, v);
        }
    }

    fn tiempos(&self, f: &Fila) {
        let a = &self.acceso;
        let adelanto = if self.generacion >= 6 && f.adelanto { 40 } else { 0 };
        let h_tapa = f.ancho + f.borde;
        let h_destapa = f.h_total - f.borde;
        let h_sinc = h_tapa + f.h_frente - adelanto;
        let v_tapa = f.alto + f.borde;
        let v_destapa = f.v_total - f.borde;
        let v_sinc = v_tapa + f.v_frente;
        let v_sinc_fin = v_sinc + f.v_pulso;
        let (mut r05, mut r07, mut r09, mut ac, mut ad, mut ae) = (0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
        let poner = |cond: u32, destino: &mut u32, bit: u32| {
            if cond != 0 {
                *destino |= bit;
            }
        };
        a.cambiar(0x11, 0x7f, 0x00);

        let t = (f.h_total >> 3) - 5;
        poner(t & 0x100, &mut ac, 0x01);
        a.idx(CRTC, 0x00, t as u8);
        let t = (f.ancho >> 3) - 1;
        poner(t & 0x100, &mut ac, 0x04);
        a.idx(CRTC, 0x01, t as u8);
        let t = (h_tapa >> 3) - 1;
        poner(t & 0x100, &mut ac, 0x10);
        a.idx(CRTC, 0x02, t as u8);
        let t = ((h_destapa >> 3) - 1) & 0x7f;
        poner(t & 0x20, &mut r05, 0x80);
        poner(t & 0x40, &mut ad, 0x01);
        a.cambiar(0x03, 0xe0, (t & 0x1f) as u8);
        let t = (h_sinc >> 3) - 1;
        poner(t & 0x100, &mut ac, 0x40);
        a.idx(CRTC, 0x04, t as u8);
        let t = (((h_sinc + f.h_pulso) >> 3) - 1) & 0x3f;
        poner(t & 0x20, &mut ad, 0x04);
        a.cambiar(0x05, 0x60, ((t & 0x1f) | r05) as u8);
        a.idx(CRTC, 0xac, ac as u8);
        a.idx(CRTC, 0xad, ad as u8);
        // La 7.ª generación no da los 44 píxeles de pulso de 1080p sin esto.
        a.cambiar(0xfc, 0xfd, if self.generacion == 7 && f.alto == 1080 { 0x02 } else { 0 });

        let t = f.v_total - 2;
        poner(t & 0x100, &mut r07, 0x01);
        poner(t & 0x200, &mut r07, 0x20);
        poner(t & 0x400, &mut ae, 0x01);
        a.idx(CRTC, 0x06, t as u8);
        let t = v_sinc - 1;
        poner(t & 0x100, &mut r07, 0x04);
        poner(t & 0x200, &mut r07, 0x80);
        poner(t & 0x400, &mut ae, 0x08);
        a.idx(CRTC, 0x10, t as u8);
        let t = (v_sinc_fin - 1) & 0x3f;
        poner(t & 0x10, &mut ae, 0x20);
        poner(t & 0x20, &mut ae, 0x40);
        a.cambiar(0x11, 0x70, (t & 0x0f) as u8);
        let t = f.alto - 1;
        poner(t & 0x100, &mut r07, 0x02);
        poner(t & 0x200, &mut r07, 0x40);
        poner(t & 0x400, &mut ae, 0x02);
        a.idx(CRTC, 0x12, t as u8);
        let t = v_tapa - 1;
        poner(t & 0x100, &mut r07, 0x08);
        poner(t & 0x200, &mut r09, 0x20);
        poner(t & 0x400, &mut ae, 0x04);
        a.idx(CRTC, 0x15, t as u8);
        let t = v_destapa - 1;
        poner(t & 0x100, &mut ae, 0x10);
        a.idx(CRTC, 0x16, t as u8);
        a.idx(CRTC, 0x07, r07 as u8);
        a.cambiar(0x09, 0xdf, r09 as u8);
        a.idx(CRTC, 0xae, (ae | 0x80) as u8);
        // Lo que la tabla de texto pone fuera de los tiempos.
        a.idx(CRTC, 0x08, 0x00);
        a.idx(CRTC, 0x14, 0x00);
        a.idx(CRTC, 0x17, 0xa3);
        a.idx(CRTC, 0x18, 0xff);
        a.cambiar(0xb6, 0x3f, if adelanto != 0 { 0x80 } else { 0 });
        a.cambiar(0x11, 0x7f, 0x80);
    }

    /// Color de 32 bits, umbrales de la cola, reloj y polaridades.
    fn salida(&self, f: &Fila) {
        let a = &self.acceso;
        a.cambiar(0xa0, 0x8f, 0x70);
        a.cambiar(0xa3, 0xf0, 0x08);
        a.cambiar(0xa8, 0xfd, 0x02);
        let (alto, bajo) = match self.generacion {
            7 => (0xe0, 0xa0),
            4.. => (0x78, 0x60),
            2.. => (0x3f, 0x2f),
            _ => (0x2f, 0x1f),
        };
        a.idx(CRTC, 0xa7, alto);
        a.idx(CRTC, 0xa6, bajo);
        let pll = if self.generacion >= 6 { f.pll_6 } else { f.pll };
        a.idx(CRTC, 0xc0, pll[0]);
        a.idx(CRTC, 0xc1, pll[1]);
        a.cambiar(0xbb, 0x0f, (pll[2] & 0xc0) | ((pll[2] & 0x3) << 4));
        let mut misc = a.leer(MISC_LEER) & !0xc0;
        if !f.v_positivo {
            misc |= 0x80;
        }
        if !f.h_positivo {
            misc |= 0x40;
        }
        a.escribir(MISC_ESCRIBIR, misc);
    }

    fn comienzo(&self, desde: u64, paso: u32) {
        let a = &self.acceso;
        let palabras = paso >> 3;
        a.idx(CRTC, 0x13, palabras as u8);
        a.idx(CRTC, 0xb0, ((palabras >> 8) & 0x3f) as u8);
        let d = desde >> 2;
        a.idx(CRTC, 0x0d, d as u8);
        a.idx(CRTC, 0x0c, (d >> 8) as u8);
        a.idx(CRTC, 0xaf, (d >> 16) as u8);
    }

    fn paleta(&self, gama: Option<&Gama>) {
        let a = &self.acceso;
        for i in 0..256usize {
            let lineal = i as u8;
            let de = |v: &Vec<u16>| v.get(i).map_or(lineal, |x| (x >> 8) as u8);
            let color = match gama {
                Some(g) => [de(&g.rojo), de(&g.verde), de(&g.azul)],
                None => [lineal; 3],
            };
            a.escribir(PALETA_INDICE, lineal);
            let _ = a.leer(SEQ);
            for c in color {
                a.escribir(PALETA_DATO, c);
                let _ = a.leer(SEQ);
            }
        }
    }

    fn esperar_retorno(&self) {
        let _ = espera::hasta(1_000_000, || self.acceso.leer(ESTADO) & 0x08 != 0);
    }

    fn pantalla(&self, encendida: bool) {
        let a = &self.acceso;
        let s1 = a.idx_leer(SEQ, 1) & !0x20;
        a.idx(SEQ, 1, if encendida { s1 } else { s1 | 0x20 });
        a.cambiar(0xb6, 0xfc, if encendida { 0 } else { 0x03 });
    }

    fn exigir(conector: u32) -> Result<(), Fallo> {
        if conector == 0 { Ok(()) } else { Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector))) }
    }

    fn direccion_de(imagen: &Imagen) -> Result<u64, Fallo> {
        imagen.vram.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la imagen no está en la memoria de video"))
    }
}

impl Chip for Ast {
    fn nombre(&self) -> String {
        format!("ASPEED, generación {} (revisión {:#04x})", self.generacion, self.revision)
    }

    fn describir(&self, texto: &mut String) {
        texto.push_str(&format!(
            "{} bytes de video; pantalla ancha: {}; modo {:?}; emisor (CRD1) {:#04x}\n",
            self.vram.total(),
            self.ancha,
            self.modo,
            self.acceso.idx_leer(CRTC, 0xd1)
        ));
    }

    fn cursor_maximo(&self) -> Option<(u32, u32)> {
        Some((CURSOR_LADO, CURSOR_LADO))
    }

    fn gama_entradas(&self) -> u32 {
        256
    }

    fn reservar(&mut self, _forma: Option<(u32, u32, u32, Formato)>, bytes: u64) -> Result<Bloque, Fallo> {
        self.vram.reservar(bytes)
    }

    fn soltar(&mut self, bloque: &Bloque) {
        self.vram.soltar_bloque(bloque);
    }

    fn vram(&self) -> Option<&Vram> {
        Some(&self.vram)
    }

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        // La consola remota mira la imagen aunque no haya monitor.
        Ok(alloc::vec![EstadoConector { id: 0, tipo: TipoConector::Vga, conectado: true, rama: None, brillo: false }])
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        Ast::exigir(conector)?;
        leer_edid(&mut Manual(Ddc(&self.acceso)))
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        Ast::exigir(conector)?;
        // Solo valen los de la tabla, haya monitor o no.
        let tope = modos_virtuales((1920, 1200), self.vram.total(), None);
        let lista = MODOS
            .iter()
            .map(|f| self.modo_de(f))
            .filter(|m| self.fila(m).is_ok() && tope.first().is_some() && u64::from(m.ancho) * u64::from(m.alto) * 4 <= self.vram.total())
            .collect();
        Ok(Some(lista))
    }

    fn firmware(&self) -> Vec<Encendida> {
        Vec::new()
    }

    fn comprobar(&self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        Ast::exigir(conector)?;
        self.fila(modo)?;
        Ast::direccion_de(imagen)?;
        if imagen.paso % 8 != 0 || imagen.paso >> 3 > 0x3fff {
            return Err(Fallo::nuevo(Causa::Argumento, format!("paso de {} bytes", imagen.paso)));
        }
        Ok(())
    }

    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.comprobar(conector, modo, imagen)?;
        let f = self.fila(modo)?;
        let desde = Ast::direccion_de(imagen)?;
        if self.antes.is_none() {
            self.antes = Some(self.guardar());
        }
        self.esperar_retorno();
        self.pantalla(false);
        self.anunciar(f);
        self.vga();
        self.tiempos(f);
        self.comienzo(desde, imagen.paso);
        self.salida(f);
        self.paleta(None);
        self.pantalla(true);
        self.modo = Some((f.ancho, f.alto));
        Ok(())
    }

    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        Ast::exigir(conector)?;
        self.comienzo(Ast::direccion_de(imagen)?, imagen.paso);
        Ok(())
    }

    fn apagar(&mut self, conector: u32) -> Result<(), Fallo> {
        Ast::exigir(conector)?;
        if self.modo.take().is_some() {
            self.pantalla(false);
        }
        Ok(())
    }

    fn cursor(&mut self, conector: u32, forma: Option<(&Imagen, (u32, u32))>) -> Result<(), Fallo> {
        Ast::exigir(conector)?;
        let Some((imagen, punta)) = forma else {
            self.forma = None;
            self.acceso.cambiar(0xcb, !0x03, 0x01);
            return Ok(());
        };
        let (w, h) = (imagen.ancho, imagen.alto);
        if w == 0 || h == 0 || w > CURSOR_LADO || h > CURSOR_LADO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("puntero de {}×{}", w, h)));
        }
        // La forma va arrimada abajo y a la derecha del cuadro de 64×64.
        let mut cuadro = alloc::vec![0u8; CURSOR_BYTES];
        let mut suma = 0u32;
        for y in 0..h {
            let origen = (imagen.cpu + y as usize * imagen.paso as usize) as *const u32;
            let fila = ((CURSOR_LADO - h + y) * CURSOR_LADO + CURSOR_LADO - w) as usize * 2;
            let mut par = 0u32;
            for x in 0..w {
                // SEGURIDAD: el píxel cae dentro del búfer mapeado.
                let p = unsafe { origen.add(x as usize).read_volatile() };
                // ARGB8888 a ARGB4444: los cuatro bits altos de cada canal.
                let v = ((p >> 16) & 0xf000) | ((p >> 12) & 0x0f00) | ((p >> 8) & 0x00f0) | ((p >> 4) & 0x000f);
                let d = fila + x as usize * 2;
                if let Some(c) = cuadro.get_mut(d..d + 2) {
                    c.copy_from_slice(&(v as u16).to_le_bytes());
                }
                if x % 2 == 0 {
                    par = v;
                } else {
                    suma = suma.wrapping_add(par | v << 16);
                }
            }
            if w % 2 != 0 {
                suma = suma.wrapping_add(par);
            }
        }
        for (n, v) in [(0usize, suma), (1, w), (2, h), (5, 0), (6, 0)] {
            let d = 64 * 64 * 2 + n * 4;
            if let Some(c) = cuadro.get_mut(d..d + 4) {
                c.copy_from_slice(&v.to_le_bytes());
            }
        }
        self.cursor.escribir(0, &cuadro);
        let en = self.cursor_en >> 3;
        self.acceso.idx(CRTC, 0xc8, en as u8);
        self.acceso.idx(CRTC, 0xc9, (en >> 8) as u8);
        self.acceso.idx(CRTC, 0xca, (en >> 16) as u8);
        self.forma = Some(((w, h), punta));
        Ok(())
    }

    fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        Ast::exigir(conector)?;
        let Some(((w, h), _)) = self.forma else { return Ok(()) };
        // `x` e `y` son la esquina de la forma; lo que se sale por arriba o
        // por la izquierda se salta corriendo el comienzo del cuadro.
        let mut salto_x = CURSOR_LADO - w;
        let mut salto_y = CURSOR_LADO - h;
        let (mut px, mut py) = (x, y);
        if px < 0 {
            salto_x = salto_x.saturating_add(px.unsigned_abs()).min(CURSOR_LADO - 1);
            px = 0;
        }
        if py < 0 {
            salto_y = salto_y.saturating_add(py.unsigned_abs()).min(CURSOR_LADO - 1);
            py = 0;
        }
        let a = &self.acceso;
        a.idx(CRTC, 0xc2, salto_x as u8);
        a.idx(CRTC, 0xc3, salto_y as u8);
        a.idx(CRTC, 0xc4, px as u8);
        a.idx(CRTC, 0xc5, ((px >> 8) & 0x0f) as u8);
        a.idx(CRTC, 0xc6, py as u8);
        a.idx(CRTC, 0xc7, ((py >> 8) & 0x07) as u8);
        // ARGB4444 y encendido.
        a.cambiar(0xcb, !0x03, 0x03);
        Ok(())
    }

    fn gama(&mut self, conector: u32, gama: Option<&Gama>) -> Result<(), Fallo> {
        Ast::exigir(conector)?;
        self.paleta(gama);
        Ok(())
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        let Some(g) = &self.antes else { return Vec::new() };
        let a = &self.acceso;
        a.cambiar(0x11, 0x7f, 0x00);
        for &(i, v) in &g.crtc {
            if i != 0x11 {
                a.idx(CRTC, i, v);
            }
        }
        if let Some(&(_, v)) = g.crtc.iter().find(|x| x.0 == 0x11) {
            a.idx(CRTC, 0x11, v);
        }
        for (i, &v) in (0u8..).zip(g.seq.iter()) {
            a.idx(SEQ, i, v);
        }
        for (i, &v) in (0u8..).zip(g.gr.iter()) {
            a.idx(GR, i, v);
        }
        a.escribir(MISC_ESCRIBIR, g.misc);
        self.modo = None;
        Vec::new()
    }

    fn ausente(&self) -> bool {
        self.acceso.leer(HABILITAR) == u8::MAX
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        video_marco::habilitar_memoria(&self.aparato)?;
        if self.acceso.leer(HABILITAR) & 1 == 0 {
            return Err(Fallo::nuevo(Causa::NoSoportado, "tras dormir la ASPEED quedó sin iniciar: arrancarla en frío no está escrito"));
        }
        self.acceso.idx(CRTC, 0x80, LLAVE);
        self.modo = None;
        self.forma = None;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("la ASPEED se volverá a programar")] })
    }
}
