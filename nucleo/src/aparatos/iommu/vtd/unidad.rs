//! Una unidad VT-d: su ventana de registros, lo que admite, el protocolo del
//! registro de mando y el paso de manos del firmware.
//!
//! Los plazos se miden con el TSC y no con el reloj: la unidad se vuelve a
//! encender al despertar de S3 antes de que el reloj esté repuesto.

use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use comun::llamadas::{Cache, Error};

use super::super::vaciar_cache;
use super::cola::Cola;
use super::contexto::Contextos;
use super::dmar::Drhd;
use super::registros::{self as r, cap, ecap, mando};
use super::remapeo::TablaRemapeo;
use crate::cpu::registros::{leer_tsc, pausa};
use crate::memoria::{DirFisica, PAGINA, zona_nucleo};
use crate::reloj::Temporizador;
use crate::sinc::{Candado, Una};

/// Plazo de cada orden al registro de mando.
const PLAZO_MANDO_NS: u64 = 1_000_000_000;
/// Mayor ventana de registros que se acepta (campo de tamaño de la DRHD: 2^15 páginas).
const VENTANA_MAXIMA: u64 = 4096 << 15;

/// Tablas con las que la unidad traduce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modo {
    /// Tabla de contexto heredada, con tablas de segundo nivel.
    Heredado,
    /// Modo escalable, con tablas de segundo nivel.
    EscalableSegundo,
    /// Modo escalable, con tablas de primer nivel (las de x86-64).
    EscalablePrimero,
}

impl Modo {
    pub fn nombre(self) -> &'static str {
        match self {
            Modo::Heredado => "modo heredado",
            Modo::EscalableSegundo => "modo escalable con segundo nivel",
            Modo::EscalablePrimero => "modo escalable con primer nivel",
        }
    }
}

/// Gira hasta que `listo` o hasta que venza el plazo.
pub fn esperar(plazo_ns: u64, mut listo: impl FnMut() -> bool) -> bool {
    let inicio = leer_tsc();
    let limite = crate::reloj::ns_a_tsc(plazo_ns);
    while !listo() {
        if leer_tsc().wrapping_sub(inicio) > limite {
            return listo();
        }
        pausa();
    }
    true
}

pub struct Unidad {
    pub indice: usize,
    pub segmento: u16,
    pub base_fisica: u64,
    /// Bytes de su ventana de registros.
    pub largo: u64,
    base: u64,
    pub version: u32,
    pub cap: u64,
    pub ecap: u64,
    /// `None`: no traduce (por una rareza o porque no puede); sus aparatos
    /// hacen DMA directo. Sus interrupciones sí se pueden remapear.
    pub modo: Option<Modo>,
    /// Niveles de las tablas y bits de bus que cubren.
    pub niveles: u32,
    pub bits_bus: u32,
    /// Traduce solo aparatos de gráficas.
    pub solo_graficas: bool,
    /// Hay que pedirle que vacíe sus búferes de escritura.
    pub vaciar_escrituras: bool,
    /// El núcleo la tiene tomada, con su cola y su raíz puestas.
    lista: AtomicBool,
    /// Tiene la traducción encendida.
    traduce: AtomicBool,
    /// Serializa el registro de mando: un pedido a la vez.
    mando: Candado<()>,
    pub(super) cola: Candado<Cola>,
    pub(super) contextos: Candado<Contextos>,
    /// Números de dominio en uso (bit por número).
    pub(super) numeros: Candado<Vec<u64>>,
    pub(super) remapeo: Una<TablaRemapeo>,
    /// Serializa la lectura de los registros de fallos.
    pub(super) fallos: Candado<()>,
    pub(super) sondeo: Temporizador,
    /// Vector de la interrupción de fallos (0 si se revisan por sondeo).
    pub(super) vector_fallos: AtomicU8,
}

impl Unidad {
    /// Mapea los registros y lee lo que la unidad admite. No la toca: puede
    /// estar traduciendo para el firmware.
    pub(super) fn nueva(indice: usize, d: &Drhd) -> Result<Unidad, Error> {
        if d.base == 0 || d.base % PAGINA != 0 {
            crate::error!("iommu: la DMAR da la dirección {:#x} para una unidad del segmento {}: BIOS rota; se sigue sin ella", d.base, d.segmento);
            return Err(Error::FormatoInvalido);
        }
        let mut largo = d.largo;
        let mut base = zona_nucleo::mapear_mmio(DirFisica(d.base), largo, Cache::SinCache)?;
        let leer = |base: u64, registro: u64| {
            // SEGURIDAD: capacidades (0x08 y 0x10) dentro de la primera página
            // de la ventana recién mapeada sin caché, alineadas a 8.
            unsafe { read_volatile((base + registro) as *const u64) }
        };
        let (c, e) = (leer(base.0, r::CAPACIDADES), leer(base.0, r::CAPACIDADES_EXT));
        if (c == u64::MAX && e == u64::MAX) || (c == 0 && e == 0) {
            crate::error!("iommu: la unidad en {:#x} no responde (capacidades {:#x}, {:#x}): BIOS rota; se sigue sin ella", d.base, c, e);
            zona_nucleo::desmapear(base, largo)?;
            return Err(Error::Hardware);
        }
        // Los registros de fallos y los del IOTLB están donde digan las
        // capacidades, que puede ser más allá de lo que declara la DMAR.
        let fin_fallos = ((c >> 24) & 0x3FF) * 16 + (((c >> 40) & 0xFF) + 1) * 16;
        let fin_iotlb = ((e >> 8) & 0x3FF) * 16 + 16;
        let necesario = fin_fallos.max(fin_iotlb).next_multiple_of(PAGINA);
        if necesario > largo {
            zona_nucleo::desmapear(base, largo)?;
            largo = necesario.min(VENTANA_MAXIMA);
            base = zona_nucleo::mapear_mmio(DirFisica(d.base), largo, Cache::SinCache)?;
        }
        let numeros = 1usize << (4 + 2 * (c & 0b111)).min(16);
        let mut mapa = Vec::new();
        mapa.try_reserve_exact(numeros.div_ceil(64)).map_err(|_| Error::SinMemoria)?;
        mapa.resize(numeros.div_ceil(64), 0u64);
        // Los números que no existen quedan tomados; el 0 no se usa (con modo
        // de caché la unidad marca con él lo no presente) y el 1 es el del paso.
        if numeros < 64 {
            mapa[0] = u64::MAX << numeros;
        }
        mapa[0] |= 0b11;
        let mut u = Unidad {
            indice,
            segmento: d.segmento,
            base_fisica: d.base,
            largo,
            base: base.0,
            version: 0,
            cap: c,
            ecap: e,
            modo: None,
            niveles: 0,
            bits_bus: 0,
            solo_graficas: false,
            vaciar_escrituras: c & cap::VACIAR_ESCRITURAS != 0,
            lista: AtomicBool::new(false),
            traduce: AtomicBool::new(false),
            mando: Candado::new(()),
            cola: Candado::new(Cola::nueva(e & ecap::COLA != 0)?),
            contextos: Candado::new(Contextos::nuevos()?),
            numeros: Candado::new(mapa),
            remapeo: Una::new(),
            fallos: Candado::new(()),
            sondeo: Temporizador::new(),
            vector_fallos: AtomicU8::new(0),
        };
        u.version = u.leer32(r::VERSION) & 0xFF;
        u.elegir_modo();
        Ok(u)
    }

    /// Elige las tablas: modo escalable si lo tiene (con segundo nivel, o con
    /// primer nivel si es lo único que hay), y si no el heredado. Del segundo
    /// nivel, la menor cantidad de niveles que cubre lo que el aparato puede
    /// direccionar (con 48 bits basta).
    fn elegir_modo(&mut self) {
        let mgaw = (((self.cap >> 16) & 0x3F) + 1) as u32;
        let escalable = self.ecap & ecap::ESCALABLE != 0 && self.ecap & ecap::COLA != 0;
        let sagaw = (self.cap >> 8) & 0x1F;
        let bits = |niveles: u32| 12 + 9 * niveles;
        let admitidos = || (3..=5u32).filter(move |n| sagaw & (1 << (n - 2)) != 0);
        let niveles = admitidos().find(|&n| bits(n) >= mgaw.min(48)).or_else(|| admitidos().last());
        let segundo = match niveles {
            Some(n) if escalable && self.ecap & ecap::SEGUNDO_NIVEL != 0 => Some((Modo::EscalableSegundo, n)),
            // La versión 6 y las siguientes no tienen invalidación por registros.
            Some(n) if self.ecap & ecap::COLA != 0 || self.version >> 4 < 6 => Some((Modo::Heredado, n)),
            _ => None,
        };
        let primero = escalable && self.ecap & ecap::PRIMER_NIVEL != 0;
        match segundo {
            Some((Modo::Heredado, _)) if primero => self.usar_primer_nivel(mgaw),
            Some((modo, n)) => {
                self.modo = Some(modo);
                self.niveles = n;
                self.bits_bus = bits(n).min(mgaw);
            }
            None if primero => self.usar_primer_nivel(mgaw),
            None => {}
        }
    }

    fn usar_primer_nivel(&mut self, mgaw: u32) {
        self.modo = Some(Modo::EscalablePrimero);
        self.niveles = 4;
        // Solo la mitad baja canónica.
        self.bits_bus = mgaw.min(47);
    }

    pub fn escalable(&self) -> bool {
        matches!(self.modo, Some(Modo::EscalableSegundo | Modo::EscalablePrimero))
    }

    pub fn lista(&self) -> bool {
        self.lista.load(Ordering::Acquire)
    }

    pub(super) fn marcar_lista(&self, lista: bool) {
        self.lista.store(lista, Ordering::Release);
    }

    pub fn traduce(&self) -> bool {
        self.traduce.load(Ordering::Acquire)
    }

    pub(super) fn marcar_traduce(&self, traduce: bool) {
        self.traduce.store(traduce, Ordering::Release);
    }

    pub fn tiene(&self, bit: u64) -> bool {
        self.ecap & bit != 0
    }

    pub fn leer32(&self, registro: u64) -> u32 {
        // SEGURIDAD: `registro` es un desplazamiento de `registros` o uno que
        // dan las capacidades, dentro de la ventana mapeada sin caché en
        // `nueva` y alineado a 4.
        unsafe { read_volatile((self.base + registro) as *const u32) }
    }

    pub fn escribir32(&self, registro: u64, valor: u32) {
        // SEGURIDAD: como en `leer32`.
        unsafe { write_volatile((self.base + registro) as *mut u32, valor) }
    }

    pub fn leer64(&self, registro: u64) -> u64 {
        // SEGURIDAD: como en `leer32`, alineado a 8.
        unsafe { read_volatile((self.base + registro) as *const u64) }
    }

    pub fn escribir64(&self, registro: u64, valor: u64) {
        // SEGURIDAD: como en `leer64`.
        unsafe { write_volatile((self.base + registro) as *mut u64, valor) }
    }

    /// Lleva a memoria una tabla (raíz, contexto, PASID, remapeo) recién
    /// escrita si la unidad no la lee con coherencia de caché.
    pub fn sincronizar(&self, virtual_: u64, largo: u64) {
        if !self.tiene(ecap::COHERENTE) {
            vaciar_cache(virtual_, largo);
        }
    }

    // --- Registro de mando -------------------------------------------------------------------

    /// Pide `bit` encendido o apagado y espera a que el estado lo confirme.
    /// Sin candado ni registro: para el apagado, con las demás CPU detenidas.
    fn mandar_sin_candado(&self, bit: u32, encendido: bool) -> bool {
        let base = self.leer32(r::ESTADO) & mando::CONSERVAR;
        self.escribir32(r::MANDO, if encendido { base | bit } else { base & !bit });
        // El vaciado de escrituras se confirma al revés: el bit se apaga.
        let esperado = encendido && bit != mando::VACIAR_ESCRITURAS;
        esperar(PLAZO_MANDO_NS, || (self.leer32(r::ESTADO) & bit != 0) == esperado)
    }

    pub(super) fn mandar(&self, bit: u32, encendido: bool, que: &str) -> Result<(), Error> {
        let _mando = self.mando.lock();
        if self.mandar_sin_candado(bit, encendido) {
            return Ok(());
        }
        crate::error!(
            "iommu: la unidad {} ({:#x}) no confirmó «{}» en {} ms (estado {:#010x}, fallos {:#010x})",
            self.indice + 1,
            self.base_fisica,
            que,
            PLAZO_MANDO_NS / 1_000_000,
            self.leer32(r::ESTADO),
            self.leer32(r::FALLOS_ESTADO)
        );
        Err(Error::Hardware)
    }

    /// Hace visibles a la unidad los cambios de tablas que no llevan
    /// invalidación (de no presente a presente).
    pub(super) fn publicar_cambios(&self) -> Result<(), Error> {
        if self.vaciar_escrituras {
            self.mandar(mando::VACIAR_ESCRITURAS, true, "vaciar los búferes de escritura")
        } else {
            Ok(())
        }
    }

    // --- Paso de manos -----------------------------------------------------------------------

    /// Apaga lo que el firmware dejó encendido: traducción, remapeo y cola de
    /// invalidación, en ese orden.
    pub(super) fn quitar_al_firmware(&self) -> Result<(), Error> {
        let estado = self.leer32(r::ESTADO);
        if estado & (mando::TRADUCIR | mando::REMAPEAR | mando::COLA) != 0 {
            crate::info!("iommu: el firmware dejó encendida la unidad {} (estado {:#010x}); se toma", self.indice + 1, estado);
        }
        if estado & mando::TRADUCIR != 0 {
            self.mandar(mando::TRADUCIR, false, "apagar la traducción del firmware")?;
        }
        if estado & mando::REMAPEAR != 0 {
            self.mandar(mando::REMAPEAR, false, "apagar el remapeo del firmware")?;
        }
        if estado & mando::COMPATIBLES != 0 {
            self.mandar(mando::COMPATIBLES, false, "cerrar las interrupciones de formato compatible")?;
        }
        if estado & mando::COLA != 0 {
            // La cola se apaga vacía.
            if !esperar(PLAZO_MANDO_NS, || self.leer64(r::COLA_CABEZA) == self.leer64(r::COLA_FIN)) {
                crate::aviso!(
                    "iommu: la cola de invalidación del firmware en la unidad {} no se vació (cabeza {:#x}, fin {:#x}); se apaga igual",
                    self.indice + 1,
                    self.leer64(r::COLA_CABEZA),
                    self.leer64(r::COLA_FIN)
                );
            }
            self.mandar(mando::COLA, false, "apagar la cola de invalidación del firmware")?;
        }
        // Errores viejos de la cola (se limpian escribiendo unos).
        self.escribir32(r::FALLOS_ESTADO, r::fallos::COLA | r::fallos::RESPUESTA | r::fallos::VENCIDA);
        Ok(())
    }

    /// Quita la memoria protegida por registros (PMR) que dejó el firmware: con
    /// la traducción encendida ya no protege nada nuevo y bloquea DMA válido.
    pub(super) fn quitar_memoria_protegida(&self) -> Result<(), Error> {
        if self.cap & (cap::PMR_BAJA | cap::PMR_ALTA) == 0 || self.leer32(r::PMR_CONTROL) & (r::PMR_HABILITAR | r::PMR_ESTADO) == 0 {
            return Ok(());
        }
        let control = self.leer32(r::PMR_CONTROL);
        self.escribir32(r::PMR_CONTROL, control & !r::PMR_HABILITAR);
        if esperar(PLAZO_MANDO_NS, || self.leer32(r::PMR_CONTROL) & r::PMR_ESTADO == 0) {
            crate::info!("iommu: se quitó la memoria protegida del firmware en la unidad {}", self.indice + 1);
            return Ok(());
        }
        crate::error!(
            "iommu: la unidad {} no soltó la memoria protegida del firmware (PMEN {:#010x}): el DMA hacia ella seguirá bloqueado",
            self.indice + 1,
            self.leer32(r::PMR_CONTROL)
        );
        Err(Error::Hardware)
    }

    /// Apaga todo para reiniciar o apagar la máquina, sin candados ni registro.
    /// La traducción de una unidad solo de gráficas se deja: su apagado espera
    /// un vaciado que algunas gráficas integradas nunca terminan (I-059).
    pub(super) fn apagar_en_silencio(&self) {
        self.escribir32(r::FALLOS_CONTROL, r::FALLOS_ENMASCARADOS);
        let estado = self.leer32(r::ESTADO);
        if estado & mando::TRADUCIR != 0 {
            if self.solo_graficas {
                if estado & mando::REMAPEAR != 0 {
                    self.mandar_sin_candado(mando::REMAPEAR, false);
                }
                return;
            }
            self.mandar_sin_candado(mando::TRADUCIR, false);
        }
        for bit in [mando::REMAPEAR, mando::COLA] {
            if estado & bit != 0 {
                self.mandar_sin_candado(bit, false);
            }
        }
    }
}
