//! Un motor de video (VDBOX o VEBOX) por execlists: su contexto, su anillo, su
//! página de estado y su lote. Se manda un trabajo y se espera a que acabe.

use alloc::format;

use controlador::espera;
use controlador::fallo::Fallo;

use crate::chip::Chip;
use crate::memoria::{Bufer, Gestor, PAGINA, Vista};
use crate::mmio::{Mmio, con_mascara, sin_mascara};
use crate::motor::{
    self, MI_BATCH_BUFFER_END, MI_BATCH_BUFFER_START, MI_FLUSH_DW, MI_FLUSH_DW_EN_GGTT, MI_FLUSH_DW_GUARDAR, MI_INVALIDAR_TLB,
    MI_LOTE_EN_PPGTT, MI_NOOP,
};
use crate::ppgtt::Espacio;

/// Vacía también la caché del motor de video (solo en VDBOX).
const MI_INVALIDAR_BSD: u32 = 1 << 7;

const RING_IPEHR: u32 = 0x68;
const RING_INSTDONE: u32 = 0x6c;
const RING_ACTHD: u32 = 0x74;
const RING_EIR: u32 = 0xb0;

/// Sitios de la página de estado donde se escribe.
const HWS_VALLA: usize = 0x100;
const HWS_DESCARTE: u64 = 0x140;

const CONTEXTO: u64 = 8 * PAGINA;
const ANILLO: u64 = 16 * 1024;
/// Cabe el peor cuadro: miles de porciones con sus listas y pesos.
const LOTE: u64 = 1 << 20;
/// Los números de contexto de video no chocan con los de copias.
const NUMEROS_DESDE: u32 = 200;
const PLAZO_US: u64 = 1_000_000;

pub(crate) const CLASE_DECODIFICAR: u32 = 1;
pub(crate) const CLASE_MEJORAR: u32 = 2;

/// Dónde está un motor y cómo se despierta y se reinicia.
#[derive(Clone, Copy)]
pub(crate) struct Sitio {
    pub base: u32,
    pub clase: u32,
    pub instancia: u32,
    /// Su bit en el registro de reinicio de la gráfica.
    pub grdom: u32,
    /// Registros para pedir que despierte y para ver que despertó.
    pub despertar: (u32, u32),
}

impl Sitio {
    fn nombre(&self) -> &'static str {
        if self.clase == CLASE_DECODIFICAR { "de video (VDBOX)" } else { "de mejora de video (VEBOX)" }
    }
}

pub(crate) struct Anillo {
    pub sitio: Sitio,
    contexto: Bufer,
    anillo: Bufer,
    pagina: Bufer,
    lote: Bufer,
    vista_contexto: Vista,
    vista_anillo: Vista,
    vista_pagina: Vista,
    vista_lote: Vista,
    /// Dónde va la próxima orden del anillo, en palabras.
    cola: usize,
    secuencia: u32,
}

impl Anillo {
    pub fn nuevo(mmio: &Mmio, chip: &Chip, gestor: &mut Gestor, espacio: &mut Espacio, sitio: Sitio) -> Result<Anillo, Fallo> {
        let mut hechos: [Option<Bufer>; 4] = [None, None, None, None];
        let armado = (|| -> Result<[Vista; 4], Fallo> {
            let mut vistas = [None, None, None, None];
            for (i, bytes) in [CONTEXTO, ANILLO, PAGINA, LOTE].into_iter().enumerate() {
                let b = gestor.crear(mmio, bytes, true)?;
                let v = Vista::nueva(&b.memoria, bytes);
                hechos[i] = Some(b);
                vistas[i] = Some(v?);
            }
            if let Some(l) = &hechos[3] {
                espacio.mapear(gestor, l.ggtt, &l.paginas, l.en_lmem, false)?;
            }
            match vistas {
                [Some(a), Some(b), Some(c), Some(d)] => Ok([a, b, c, d]),
                _ => Err(Fallo::protocolo("un búfer del motor sin mapeo")),
            }
        })();
        match (armado, hechos) {
            (Ok([vista_contexto, vista_anillo, vista_pagina, vista_lote]), [Some(contexto), Some(anillo), Some(pagina), Some(lote)]) => {
                let mut a = Anillo { sitio, contexto, anillo, pagina, lote, vista_contexto, vista_anillo, vista_pagina, vista_lote, cola: 0, secuencia: 0 };
                a.armar(chip, espacio);
                Ok(a)
            }
            (r, hechos) => {
                for b in hechos.into_iter().flatten() {
                    gestor.soltar(mmio, b);
                }
                Err(r.err().unwrap_or_else(|| Fallo::protocolo("un motor de video a medio armar")))
            }
        }
    }

    /// Suelta sus búferes. El motor tiene que estar parado.
    pub fn soltar(self, mmio: &Mmio, gestor: &mut Gestor, espacio: &mut Espacio) {
        espacio.desmapear(gestor, self.lote.ggtt, self.lote.bytes);
        let Anillo { contexto, anillo, pagina, lote, vista_contexto, vista_anillo, vista_pagina, vista_lote, .. } = self;
        drop((vista_contexto, vista_anillo, vista_pagina, vista_lote));
        for b in [contexto, anillo, pagina, lote] {
            gestor.soltar(mmio, b);
        }
    }

    /// El contexto sin estrenar y el anillo vacío.
    fn armar(&mut self, chip: &Chip, espacio: &Espacio) {
        self.vista_anillo.poner_cero();
        self.vista_pagina.poner_cero();
        self.cola = 0;
        self.secuencia = 0;
        motor::imagen_de_contexto(&self.vista_contexto, chip, self.sitio.base, self.anillo.ggtt, ANILLO, espacio.raiz());
    }

    /// Hace `f` con este motor despierto.
    fn despierto<T>(&self, mmio: &Mmio, f: impl FnOnce() -> Result<T, Fallo>) -> Result<T, Fallo> {
        let (pedir, visto) = self.sitio.despertar;
        mmio.despierto(|| {
            mmio.escribir(pedir, con_mascara(1));
            let r = mmio.esperar("el motor de video no despertó", visto, 1, 1, 50_000).and_then(|_| f());
            mmio.escribir(pedir, sin_mascara(1));
            r
        })
    }

    /// El motor en modo execlists, con su página de estado.
    pub fn habilitar(&self, mmio: &Mmio, chip: &Chip) -> Result<(), Fallo> {
        self.despierto(mmio, || {
            motor::habilitar_anillo(mmio, chip, self.sitio.base, self.pagina.ggtt);
            Ok(())
        })
    }

    fn descriptor(&self, chip: &Chip) -> (u32, u32) {
        // Direccionamiento de 64 bits, válido y con privilegio.
        let bajo = self.contexto.ggtt as u32 | 3 << 3 | 1 << 0 | 1 << 8;
        let numero = NUMEROS_DESDE + self.sitio.clase * 8 + self.sitio.instancia;
        let mut alto = numero << (37 - 32);
        if chip.graficos >= 1100 {
            alto |= self.sitio.instancia << (48 - 32) | self.sitio.clase << (61 - 32);
        }
        (bajo, alto)
    }

    fn anotar(&mut self, ordenes: &[u32]) {
        let palabras = (ANILLO / 4) as usize;
        let largo = ordenes.len().next_multiple_of(2);
        if self.cola.saturating_add(largo) > palabras {
            for i in self.cola..palabras {
                self.vista_anillo.escribir32(i * 4, MI_NOOP);
            }
            self.cola = 0;
        }
        for i in 0..largo {
            self.vista_anillo.escribir32((self.cola + i) * 4, ordenes.get(i).copied().unwrap_or(MI_NOOP));
        }
        self.cola = (self.cola + largo) % palabras;
        motor::poner_cola(&self.vista_contexto, (self.cola * 4) as u32);
    }

    /// Manda `ordenes` en el lote y espera a que el motor acabe. Si no acaba, lo
    /// reinicia y devuelve dónde quedó.
    pub fn ejecutar(&mut self, mmio: &Mmio, chip: &Chip, espacio: &Espacio, ordenes: &[u32], que: &str) -> Result<(), Fallo> {
        let maximo = (LOTE / 4) as usize - 2;
        if ordenes.len() > maximo {
            return Err(Fallo::no_soportado(&format!("{que}: un lote de {} palabras (caben {maximo})", ordenes.len())));
        }
        for (i, &p) in ordenes.iter().enumerate() {
            self.vista_lote.escribir32(i * 4, p);
        }
        self.vista_lote.escribir32(ordenes.len() * 4, MI_BATCH_BUFFER_END);
        self.vista_lote.escribir32(ordenes.len() * 4 + 4, MI_NOOP);

        self.secuencia = self.secuencia.wrapping_add(1).max(1);
        let valla = self.secuencia;
        let pagina = self.pagina.ggtt;
        let vaciar = if self.sitio.clase == CLASE_DECODIFICAR { MI_INVALIDAR_BSD } else { 0 };
        let anillo = [
            MI_FLUSH_DW | MI_FLUSH_DW_GUARDAR | MI_INVALIDAR_TLB | vaciar,
            (pagina + HWS_DESCARTE) as u32 | MI_FLUSH_DW_EN_GGTT,
            0,
            0,
            MI_BATCH_BUFFER_START | MI_LOTE_EN_PPGTT,
            self.lote.ggtt as u32,
            (self.lote.ggtt >> 32) as u32,
            MI_NOOP,
            MI_FLUSH_DW | MI_FLUSH_DW_GUARDAR,
            (pagina + HWS_VALLA as u64) as u32 | MI_FLUSH_DW_EN_GGTT,
            0,
            valla,
        ];
        self.anotar(&anillo);
        let (bajo, alto) = self.descriptor(chip);
        let base = self.sitio.base;
        let vista = &self.vista_pagina;
        let fin = self.despierto(mmio, || {
            motor::lanzar_contexto(mmio, chip, base, bajo, alto)?;
            if espera::hasta(PLAZO_US, || vista.leer32(HWS_VALLA) == valla) {
                return Ok(());
            }
            Err(Fallo::plazo(&format!(
                "{que} en el motor {} {base:#x}: cabeza {:#x}, cola {:#x}, ACTHD {:#x}, IPEHR {:#x}, INSTDONE {:#x}, EIR {:#x}",
                self.sitio.nombre(),
                mmio.leer(base + motor::RING_HEAD),
                mmio.leer(base + motor::RING_TAIL),
                mmio.leer(base + RING_ACTHD),
                mmio.leer(base + RING_IPEHR),
                mmio.leer(base + RING_INSTDONE),
                mmio.leer(base + RING_EIR),
            )))
        });
        controlador::pci::dma::recoger();
        match fin {
            Ok(()) => Ok(()),
            Err(mut f) => {
                if let Err(r) = self.reiniciar(mmio, chip, espacio) {
                    f.texto = format!("{}; y no se pudo reiniciar el motor: {r}", f.texto);
                }
                Err(f)
            }
        }
    }

    /// Para el motor: ni ejecuta ni toca memoria.
    pub fn parar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        self.despierto(mmio, || motor::reiniciar_anillo(mmio, self.sitio.base, self.sitio.grdom, self.sitio.nombre()))
    }

    pub fn reiniciar(&mut self, mmio: &Mmio, chip: &Chip, espacio: &Espacio) -> Result<(), Fallo> {
        self.parar(mmio)?;
        self.armar(chip, espacio);
        self.habilitar(mmio, chip)
    }

    /// Tras dormir: la GGTT y el motor.
    pub fn reanudar(&mut self, mmio: &Mmio, chip: &Chip, gestor: &mut Gestor, espacio: &Espacio) -> Result<(), Fallo> {
        for b in [&self.contexto, &self.anillo, &self.pagina, &self.lote] {
            gestor.reponer(mmio, b);
        }
        self.reiniciar(mmio, chip, espacio)
    }
}
