//! El chip por SDIO. Por la función 1 se llega a su plano de fondo (ventana de
//! 32 KiB): con ella se carga el firmware y la NVRAM en su memoria y se atienden
//! sus avisos. Por la función 2 van las tramas, con la cabecera SDPCM (órdenes,
//! avisos y datos, con crédito de envío que da el chip) y dentro la BCDC.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::Cell;

use biblioteca::tiempo::monotonico;
use broadcom_bus::{COMUN, Chip, Placa, comun, nucleo, nvram};
use controlador::buses::sdio::AparatoSdio;
use controlador::familias::wifi::ErrorTx;
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, espera};

use crate::eventos;
use crate::firmware::{self, Archivos};
use crate::transporte::{Recogido, Transporte};
use crate::wl;

pub const AVISO_SDIO: u32 = 1;

// Registros de la función 1.
const WATERMARK: u32 = 0x1_0008;
const DEVICE_CTL: u32 = 0x1_0009;
const VENTANA: u32 = 0x1_000A;
const CONTROL_DE_TRAMA: u32 = 0x1_000D;
const RELOJ: u32 = 0x1_000E;
const RESISTENCIAS: u32 = 0x1_000F;
const QUEDAN_BAJO: u32 = 0x1_001B;
const QUEDAN_ALTO: u32 = 0x1_001C;
const OCUPADO: u32 = 0x1_001D;
const DESPERTAR: u32 = 0x1_001E;
const SUENO: u32 = 0x1_001F;
/// Bit de la dirección que pide acceso de 32 bits.
const DE_32: u32 = 0x8000;
const MASCARA_VENTANA: u32 = 0x7FFF;

// `RELOJ`.
const FORZAR_ALP: u8 = 0x01;
const FORZAR_HT: u8 = 0x02;
const PIDE_ALP: u8 = 0x08;
const PIDE_HT: u8 = 0x10;
const SIN_PEDIDOS_DEL_CHIP: u8 = 0x20;
const HAY_ALP: u8 = 0x40;
const HAY_HT: u8 = 0x80;

// `SUENO`.
const DESPIERTO: u8 = 0x01;
const ENCENDIDO: u8 = 0x02;

// Funciones comunes de Broadcom (CCCR).
const CCCR_ABORTAR: u32 = 0x06;
const CCCR_CAPACIDAD: u32 = 0xF0;
const CCCR_CONTROL: u32 = 0xF1;

// Del núcleo SDIO del chip.
const ESTADO_INT: u32 = 0x20;
const MASCARA_INT: u32 = 0x24;
const BUZON_AL_CHIP: u32 = 0x40;
const DATOS_AL_CHIP: u32 = 0x48;
const DATOS_DEL_CHIP: u32 = 0x4C;

const INT_CONTROL_DE_FLUJO: u32 = 1 << 4;
const INT_CAMBIO_DE_FLUJO: u32 = 1 << 5;
const INT_HAY_TRAMA: u32 = 1 << 6;
const INT_BUZON: u32 = 1 << 7;
const INT_CHIP_ACTIVO: u32 = 1 << 29;
const MASCARA_DEL_EQUIPO: u32 = 0xF0 | INT_CHIP_ACTIVO;

const RECIBIDO_NAK: u32 = 1 << 0;
const RECIBIDO_INT: u32 = 1 << 1;
const BUZON_NAK_ATENDIDO: u32 = 0x0001;
const BUZON_DETENIDO: u32 = 0x0010;
const BUZON_FLUJO: u32 = 0x0004;
const VERSION_SDPCM: u32 = 4;

// Canales SDPCM.
const CANAL_CONTROL: u8 = 0;
const CANAL_AVISOS: u8 = 1;
const CANAL_DATOS: u8 = 2;

const CABECERA_SDPCM: usize = 12;
const PRIMERA_LECTURA: usize = 64;
const MAX_TRAMA: usize = 2048;
/// Las respuestas a órdenes pueden ser más largas que una trama.
const MAX_CONTROL: usize = 8192 + 64;
const MAX_ORDEN: usize = 8192;
const MAX_COLA: usize = 64;
const PLAZO_ORDEN_NS: i64 = 2_500_000_000;
/// Tramas que se leen en una pasada antes de devolver el hilo.
const POR_PASADA: usize = 64;

/// Chip, máscara de revisiones y firmware.
const TABLA: &[(u32, u32, &str)] = &[
    (43143, !0, "brcmfmac43143-sdio"),
    (0x4324, 0x0000_001F, "brcmfmac43241b0-sdio"),
    (0x4324, 0x0000_0020, "brcmfmac43241b4-sdio"),
    (0x4324, 0xFFFF_FFC0, "brcmfmac43241b5-sdio"),
    (0x4329, !0, "brcmfmac4329-sdio"),
    (0x4330, !0, "brcmfmac4330-sdio"),
    (0x4334, !0, "brcmfmac4334-sdio"),
    (43340, !0, "brcmfmac43340-sdio"),
    (43341, !0, "brcmfmac43340-sdio"),
    (0x4335, !0, "brcmfmac4335-sdio"),
    (43362, 0xFFFF_FFFE, "brcmfmac43362-sdio"),
    (0x4339, !0, "brcmfmac4339-sdio"),
    (43430, 0x0000_0001, "brcmfmac43430a0-sdio"),
    (43430, 0x0000_0002, "brcmfmac43430-sdio"),
    (43430, 0xFFFF_FFFC, "brcmfmac43430b0-sdio"),
    (0x4345, 0x0000_0200, "brcmfmac43456-sdio"),
    (0x4345, 0xFFFF_FDC0, "brcmfmac43455-sdio"),
    (43454, 0x0000_0040, "brcmfmac43455-sdio"),
    (0x4354, !0, "brcmfmac4354-sdio"),
    (0x4356, !0, "brcmfmac4356-sdio"),
    (0x4359, !0, "brcmfmac4359-sdio"),
    (43751, !0, "brcmfmac43752-sdio"),
    (43752, !0, "brcmfmac43752-sdio"),
    (0x4373, !0, "brcmfmac4373-sdio"),
    (43012, !0, "brcmfmac43012-sdio"),
    (43439, !0, "brcmfmac43439-sdio"),
];

/// El plano de fondo visto por la función 1.
struct Plano {
    f1: Box<dyn AparatoSdio>,
    ventana: Cell<u32>,
    /// Dirección del núcleo SDIO, para limpiar sus avisos al arrancar.
    nucleo: Cell<u32>,
}

impl Plano {
    /// Deja la ventana en la zona de `direccion` y da el desplazamiento.
    fn apuntar(&self, direccion: u32) -> Result<u32, Fallo> {
        let base = direccion & !MASCARA_VENTANA;
        if self.ventana.get() != base {
            let v = base >> 8;
            for i in 0..3u32 {
                self.f1.escribir8(VENTANA + i, (v >> (8 * i)) as u8)?;
            }
            self.ventana.set(base);
        }
        Ok((direccion & MASCARA_VENTANA) | DE_32)
    }

    fn leer_memoria(&self, mut direccion: u32, destino: &mut [u8]) -> Result<(), Fallo> {
        for trozo in destino.chunks_mut(4) {
            let palabra = self.leer32(direccion)?.to_le_bytes();
            let n = trozo.len().min(4);
            trozo.copy_from_slice(palabra.get(..n).unwrap_or(&[]));
            direccion = direccion.wrapping_add(4);
        }
        Ok(())
    }

    /// Escribe en la memoria del chip, rellenando a 4 bytes.
    fn escribir_memoria(&self, mut direccion: u32, datos: &[u8]) -> Result<(), Fallo> {
        let mut resto = datos;
        while !resto.is_empty() {
            let en_ventana = (MASCARA_VENTANA + 1 - (direccion & MASCARA_VENTANA)) as usize;
            let n = resto.len().min(en_ventana);
            let (trozo, despues) = resto.split_at(n);
            let donde = self.apuntar(direccion)?;
            if n % 4 == 0 {
                self.f1.escribir(donde, trozo, false)?;
            } else {
                let mut relleno = trozo.to_vec();
                relleno.resize(n.next_multiple_of(4), 0);
                self.f1.escribir(donde, &relleno, false)?;
            }
            direccion = direccion.wrapping_add(n as u32);
            resto = despues;
        }
        Ok(())
    }
}

impl Placa for Plano {
    fn leer32(&self, direccion: u32) -> Result<u32, Fallo> {
        let donde = self.apuntar(direccion)?;
        let mut b = [0u8; 4];
        self.f1.leer(donde, &mut b, false)?;
        let mut valor = u32::from_le_bytes(b);
        // El 4339 contesta ser un 4335: se distingue por la revisión.
        if direccion == COMUN + comun::IDENTIDAD
            && matches!(self.f1.aparato(), 0x4335 | 0x4339)
            && (valor >> 16) & 0xF >= 2
        {
            valor = (valor & !0xFFFF) | 0x4339;
        }
        Ok(valor)
    }

    fn escribir32(&self, direccion: u32, valor: u32) -> Result<(), Fallo> {
        let donde = self.apuntar(direccion)?;
        self.f1.escribir(donde, &valor.to_le_bytes(), false)
    }

    fn activar(&self, vector: u32) -> Result<(), Fallo> {
        if self.nucleo.get() != 0 {
            self.escribir32(self.nucleo.get() + ESTADO_INT, u32::MAX)?;
        }
        if vector != 0 {
            self.escribir_memoria(0, &vector.to_le_bytes())?;
        }
        Ok(())
    }
}

/// Una trama que espera crédito para salir.
struct PorSalir {
    datos: Vec<u8>,
    prioridad: u8,
    marca: u32,
}

pub struct Sdio {
    plano: Plano,
    f2: Box<dyn AparatoSdio>,
    avisos: Avisos,
    firmware: Archivos,
    chip: Chip,
    base: &'static str,
    nucleo_rev: u8,
    /// El chip guarda y repone su estado al dormir: se duerme por `SUENO`.
    guarda_estado: bool,
    dormido: bool,
    hubo_actividad: bool,
    tx_seq: u8,
    tx_max: u8,
    rx_seq: u8,
    flujo_por_prioridad: u8,
    flujo_parado: bool,
    esperando_nak: bool,
    cola: VecDeque<PorSalir>,
    pedido: u16,
    /// La respuesta de control que llegó.
    respuesta: Option<Vec<u8>>,
    pendiente: Recogido,
    detenido: bool,
    perdidas: u32,
}

/// El bloque de la función 2 que conviene a cada chip.
fn bloque_de_datos(aparato: u16) -> u16 {
    match aparato {
        0xaae8 | 0x4373 | 0x4359 | 0x4354 | 0x4356 => 256,
        0x4329 => 128,
        _ => 512,
    }
}

/// Marca de agua de la función 2 y, si la lleva, la de ocupado.
fn marca_de_agua(aparato: u16) -> (u8, Option<u8>) {
    match aparato {
        0xaae7 | 0xaae8 | 0x4373 => (0x40, Some(0x40 | 0x80)),
        0xa804 => (0x60, Some(0x50 | 0x80)),
        0x4329 | 0x4339 => (48, Some(80 | 0x80)),
        0xa9bf => (0x60, Some(0x50 | 0x80)),
        0x4359 | 0x4354 | 0x4356 => (0x40, Some(0x40 | 0x80)),
        _ => (0x08, None),
    }
}

impl Sdio {
    pub fn nuevo(
        aparato: Box<dyn AparatoSdio>,
        avisos: Avisos,
        firmware: Archivos,
        diario: &mut Diario,
    ) -> Result<Sdio, Fallo> {
        if aparato.funcion() != 1 {
            return Err(Fallo::nuevo(Causa::Argumento, "este chip se maneja por su función 1"));
        }
        let f2 = aparato.hermana(2).map_err(|f| f.en("pedir la función 2, la de los datos"))?;
        let plano = Plano { f1: aparato, ventana: Cell::new(u32::MAX), nucleo: Cell::new(0) };
        let chip = preparar_bus(&plano)?;
        let base = firmware::base(TABLA, chip.id, u32::from(chip.rev))?;
        diario.anotar(format!("SDIO: {} rev {}, firmware {base}", chip.nombre(), chip.rev));
        let mut s = Sdio {
            plano,
            f2,
            avisos,
            firmware,
            chip,
            base,
            nucleo_rev: 0,
            guarda_estado: false,
            dormido: false,
            hubo_actividad: true,
            tx_seq: 0,
            tx_max: 0,
            rx_seq: 0,
            flujo_por_prioridad: 0,
            flujo_parado: false,
            esperando_nak: false,
            cola: VecDeque::new(),
            pedido: 0,
            respuesta: None,
            pendiente: Recogido::default(),
            detenido: false,
            perdidas: 0,
        };
        s.cargar(diario)?;
        Ok(s)
    }

    fn f1(&self) -> &dyn AparatoSdio {
        self.plano.f1.as_ref()
    }

    fn registro(&self, desplazamiento: u32) -> u32 {
        self.plano.nucleo.get().wrapping_add(desplazamiento)
    }

    /// Carga firmware y NVRAM, suelta el procesador y abre la función 2.
    fn cargar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        let sdio = self
            .chip
            .nucleo(nucleo::SDIO)
            .ok_or_else(|| Fallo::protocolo(format!("{}: sin núcleo SDIO", self.chip.nombre())))?;
        self.plano.nucleo.set(sdio.base);
        self.nucleo_rev = sdio.rev;
        self.dormido = false;
        self.detenido = false;
        self.tx_seq = u8::MAX;
        self.tx_max = 0;
        self.rx_seq = 0;
        self.esperando_nak = false;
        self.flujo_parado = false;
        self.flujo_por_prioridad = 0;
        self.cola.clear();
        self.pendiente = Recogido::default();

        self.plano.f1.fijar_bloque(64)?;
        // Que el chip no apague su SDIO por su cuenta.
        if sdio.rev >= 12 {
            let v = self.f1().leer8(SUENO)?;
            if v & DESPIERTO == 0 {
                self.f1().escribir8(SUENO, v | DESPIERTO)?;
            }
        }
        // Un reinicio de la tarjeta reinicia también el plano de fondo.
        let control = self.f1().leer8_comun(CCCR_CONTROL)?;
        self.f1().escribir8_comun(CCCR_CONTROL, control | 0x02)?;
        let pmu = self.chip.pmu(&self.plano)?;
        let v = self.plano.leer32(pmu.base + comun::PMU_CONTROL)?;
        // Al reiniciar el plano de fondo, la PMU recarga sus valores de encendido.
        self.plano.escribir32(pmu.base + comun::PMU_CONTROL, v | 0x2 << 13)?;

        self.chip.preparar_carga(&self.plano).map_err(|f| f.en("parar el procesador"))?;
        self.chip.medir_ram(&self.plano).map_err(|f| f.en("medir la memoria"))?;
        let imagen = firmware::leer(&self.firmware, self.base, ".bin")?;
        let (nombre, texto) = firmware::si_esta(&self.firmware, self.base, ".txt").ok_or_else(|| {
            Fallo::nuevo(
                Causa::FaltaFirmware,
                format!(
                    "falta brcm/{}.txt: por SDIO el chip no guarda sus ajustes y sin la NVRAM de la placa no arranca",
                    self.base
                ),
            )
        })?;
        let ajustes = nvram::preparar(&texto, None).ok_or_else(|| Fallo::protocolo(format!("{nombre}: NVRAM sin valores")))?;
        diario.anotar(format!("NVRAM de {nombre}"));
        let ram = self.chip.ramsize as usize;
        if imagen.len() < 4 || imagen.len().saturating_add(ajustes.len()) > ram {
            return Err(Fallo::protocolo(format!(
                "el firmware de {} bytes y la NVRAM no caben en los {ram} del chip",
                imagen.len()
            )));
        }
        let inicio = self.chip.rambase;
        self.plano.escribir_memoria(inicio, &imagen).map_err(|f| f.en("escribir el firmware"))?;
        let en = inicio.wrapping_add((ram - ajustes.len()) as u32);
        self.plano.escribir_memoria(en, &ajustes).map_err(|f| f.en("escribir la NVRAM"))?;
        // Se comprueba el principio y el cierre: un bus mal afinado corrompe la carga.
        let mut vuelta = vec![0u8; imagen.len().min(512) & !3];
        self.plano.leer_memoria(inicio, &mut vuelta)?;
        if imagen.get(..vuelta.len()) != Some(vuelta.as_slice()) {
            return Err(Fallo::protocolo("lo leído de la memoria del chip no es el firmware que se escribió"));
        }
        let vector = imagen.first_chunk::<4>().map_or(0, |b| u32::from_le_bytes(*b));
        self.chip.arrancar(&self.plano, vector).map_err(|f| f.en("soltar el procesador"))?;
        self.abrir_datos()?;
        self.preparar_protocolo()
    }

    fn pedir_reloj(&self) -> Result<(), Fallo> {
        self.f1().escribir8(RELOJ, PIDE_HT)?;
        let mut visto = Ok(0);
        let listo = espera::hasta(1_000_000, || {
            visto = self.f1().leer8(RELOJ);
            visto.as_ref().map_or(true, |v| v & (HAY_HT | HAY_ALP) == HAY_HT | HAY_ALP)
        });
        let v = visto?;
        if !listo {
            return Err(Fallo::plazo(&format!("el reloj rápido del chip (reloj {v:#04x})")));
        }
        Ok(())
    }

    fn abrir_datos(&mut self) -> Result<(), Fallo> {
        self.pedir_reloj()?;
        let reloj = self.f1().leer8(RELOJ)?;
        self.f1().escribir8(RELOJ, reloj | FORZAR_HT)?;
        self.plano.escribir32(self.registro(DATOS_AL_CHIP), VERSION_SDPCM << 16)?;
        self.f2.fijar_bloque(bloque_de_datos(self.f1().aparato()).min(self.f2.bloque_maximo()))?;
        self.f2.habilitar(3000).map_err(|f| f.en("el firmware no abrió la función de datos: no arrancó"))?;
        self.plano.escribir32(self.registro(MASCARA_INT), MASCARA_DEL_EQUIPO)?;
        let (marca, ocupado) = marca_de_agua(self.f1().aparato());
        self.f1().escribir8(WATERMARK, marca)?;
        if let Some(ocupado) = ocupado {
            let v = self.f1().leer8(DEVICE_CTL)?;
            self.f1().escribir8(DEVICE_CTL, v | 0x10)?;
            self.f1().escribir8(OCUPADO, ocupado)?;
        }
        self.guarda_estado = guarda_estado(&self.plano, &self.chip)?;
        if self.guarda_estado {
            // El 43012 espera el reloj lento al despertar; los demás, el rápido.
            let espera_alp = self.chip.id == 43012;
            let v = self.f1().leer8(DESPERTAR)?;
            self.f1().escribir8(DESPERTAR, v | if espera_alp { 0x01 } else { 0x02 })?;
            let sin_descifrar = matches!(self.chip.id, 43751 | 43752 | 43012);
            let capacidad = if sin_descifrar { 0x08 } else { 0x02 | 0x04 };
            self.f1().escribir8_comun(CCCR_CAPACIDAD, capacidad)?;
            self.f1().escribir8(RELOJ, if espera_alp { PIDE_HT } else { FORZAR_HT })?;
        }
        self.plano.f1.vincular_interrupcion(&self.avisos, AVISO_SDIO)?;
        self.f2.vincular_interrupcion(&self.avisos, AVISO_SDIO)
    }

    /// Sin agrupar tramas del chip al equipo: cada lectura es una trama.
    fn preparar_protocolo(&mut self) -> Result<(), Fallo> {
        let datos = wl::variable("bus:txglom", &0u32.to_le_bytes());
        match self.orden(0, wl::ESCRIBIR_VAR, true, &datos, 0) {
            Err(f) if f.causa != Causa::Rechazado => Err(f.en("desactivar la agrupación de tramas")),
            _ => Ok(()),
        }
    }

    // --- Sueño ---

    fn despertar(&mut self) -> Result<(), Fallo> {
        self.hubo_actividad = true;
        if !self.dormido {
            return Ok(());
        }
        if self.guarda_estado && self.nucleo_rev >= 12 {
            let mut visto = 0;
            let mut veces = 0u32;
            loop {
                // El primer intento solo despierta al chip y puede fallar.
                let _ = self.f1().escribir8(SUENO, DESPIERTO);
                espera::pausa_us(50);
                if let Ok(v) = self.f1().leer8(SUENO) {
                    visto = v;
                    if v & (DESPIERTO | ENCENDIDO) == DESPIERTO | ENCENDIDO {
                        break;
                    }
                }
                veces += 1;
                if veces > 2000 {
                    return Err(Fallo::plazo(&format!("el chip en despertar (sueño {visto:#04x})")));
                }
            }
        } else {
            self.pedir_reloj()?;
        }
        self.dormido = false;
        Ok(())
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        if self.dormido {
            return Ok(());
        }
        if self.guarda_estado && self.nucleo_rev >= 12 {
            if self.f1().leer8(RELOJ)? & 0x1F == 0 {
                self.f1().escribir8(RELOJ, PIDE_ALP)?;
            }
            self.f1().escribir8(SUENO, 0)?;
        } else {
            self.f1().escribir8(RELOJ, 0)?;
        }
        self.dormido = true;
        Ok(())
    }

    // --- Tramas ---

    fn direccion_de_datos(&self) -> Result<u32, Fallo> {
        self.plano.apuntar(COMUN)
    }

    /// Hay crédito para mandar otra trama.
    fn credito(&self) -> bool {
        let libre = self.tx_max.wrapping_sub(self.tx_seq);
        libre != 0 && libre & 0x80 == 0
    }

    /// Manda `carga` por `canal`, con la cabecera SDPCM.
    fn mandar(&mut self, canal: u8, carga: &[u8]) -> Result<(), Fallo> {
        let largo = CABECERA_SDPCM + carga.len();
        let mut t = Vec::with_capacity(largo.next_multiple_of(4));
        let corto = u16::try_from(largo).map_err(|_| Fallo::nuevo(Causa::Argumento, "la trama SDIO es demasiado larga"))?;
        t.extend_from_slice(&corto.to_le_bytes());
        t.extend_from_slice(&(!corto).to_le_bytes());
        let cabecera = u32::from(self.tx_seq) | u32::from(canal) << 8 | (CABECERA_SDPCM as u32) << 24;
        t.extend_from_slice(&cabecera.to_le_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(carga);
        t.resize(largo.next_multiple_of(4), 0);
        let donde = self.direccion_de_datos()?;
        match self.f2.escribir(donde, &t, false) {
            Ok(()) => {
                self.tx_seq = self.tx_seq.wrapping_add(1);
                Ok(())
            }
            Err(f) => {
                // La trama a medias se descarta en el chip.
                let _ = self.f1().escribir8_comun(CCCR_ABORTAR, 2);
                let _ = self.f1().escribir8(CONTROL_DE_TRAMA, 0x02);
                Err(f.en("escribir una trama"))
            }
        }
    }

    fn vaciar(&mut self, salida: &mut Recogido) {
        while self.credito() && !self.flujo_parado {
            let Some(t) = self.cola.front() else { return };
            if self.flujo_por_prioridad & (1 << t.prioridad) != 0 {
                return;
            }
            let Some(t) = self.cola.pop_front() else { return };
            if let Err(f) = self.despertar() {
                salida.notas.push(f.texto);
                salida.enviadas.push((t.marca, false));
                return;
            }
            let bien = match self.mandar(CANAL_DATOS, &t.datos) {
                Ok(()) => true,
                Err(f) => {
                    salida.notas.push(f.texto);
                    false
                }
            };
            salida.enviadas.push((t.marca, bien));
            salida.hay_lugar = true;
        }
    }

    /// Descarta la trama que se estaba leyendo; con `repetir`, la vuelve a pedir.
    fn descartar(&mut self, repetir: bool, salida: &mut Recogido) {
        self.perdidas = self.perdidas.saturating_add(1);
        let _ = self.f1().escribir8_comun(CCCR_ABORTAR, 2);
        if let Err(f) = self.f1().escribir8(CONTROL_DE_TRAMA, 0x01) {
            salida.notas.push(f.texto);
            return;
        }
        let vacio = espera::hasta(100_000, || {
            let alto = self.f1().leer8(QUEDAN_ALTO);
            let bajo = self.f1().leer8(QUEDAN_BAJO);
            matches!((alto, bajo), (Ok(0), Ok(0))) || self.f1().ausente()
        });
        if !vacio {
            salida.notas.push(String::from("el chip no terminó de descartar la trama"));
        }
        if repetir && self.plano.escribir32(self.registro(BUZON_AL_CHIP), RECIBIDO_NAK).is_ok() {
            self.esperando_nak = true;
        }
    }

    /// Lee una trama. `false` si no queda ninguna.
    fn leer_trama(&mut self, salida: &mut Recogido) -> Result<bool, Fallo> {
        let donde = self.direccion_de_datos()?;
        let mut t = vec![0u8; PRIMERA_LECTURA];
        if let Err(f) = self.f2.leer(donde, &mut t, true) {
            salida.notas.push(f.en("leer la cabecera de una trama").texto);
            self.descartar(true, salida);
            return Ok(false);
        }
        let largo = usize::from(wl::le16(&t, 0).unwrap_or(0));
        let comprobacion = wl::le16(&t, 2).unwrap_or(0);
        if largo == 0 && comprobacion == 0 {
            return Ok(false);
        }
        let canal = t.get(5).copied().unwrap_or(0) & 0x0F;
        let tope = if canal == CANAL_CONTROL { MAX_CONTROL } else { MAX_TRAMA };
        if (largo as u16) != !comprobacion || largo < CABECERA_SDPCM || largo > tope {
            salida.notas.push(format!("cabecera de trama imposible: largo {largo}, comprobación {comprobacion:#06x}"));
            self.descartar(false, salida);
            return Ok(false);
        }
        if largo > PRIMERA_LECTURA {
            let bloque = usize::from(bloque_de_datos(self.f1().aparato())).max(4);
            let falta = largo - PRIMERA_LECTURA;
            let falta = if falta > bloque { falta.next_multiple_of(bloque) } else { falta.next_multiple_of(4) };
            let mut resto = vec![0u8; falta];
            if let Err(f) = self.f2.leer(donde, &mut resto, true) {
                salida.notas.push(f.en("leer el resto de una trama").texto);
                self.descartar(true, salida);
                return Ok(false);
            }
            t.extend_from_slice(&resto);
        }
        t.truncate(largo);
        let octeto = |i: usize| t.get(i).copied().unwrap_or(0);
        let (secuencia, datos_desde) = (octeto(4), usize::from(octeto(7)));
        let (flujo, ventana) = (octeto(8), octeto(9));
        if datos_desde < CABECERA_SDPCM || datos_desde > largo {
            salida.notas.push(format!("trama {secuencia}: los datos empiezan en {datos_desde} de {largo}"));
            return Ok(true);
        }
        if secuencia != self.rx_seq {
            self.perdidas = self.perdidas.saturating_add(u32::from(secuencia.wrapping_sub(self.rx_seq)));
        }
        self.rx_seq = secuencia.wrapping_add(1);
        self.flujo_por_prioridad = flujo;
        self.tx_max = if ventana.wrapping_sub(self.tx_seq) > 0x40 { self.tx_seq.wrapping_add(2) } else { ventana };
        let carga = t.get(datos_desde..).unwrap_or(&[]);
        match canal {
            CANAL_CONTROL => self.respuesta = Some(carga.to_vec()),
            CANAL_AVISOS | CANAL_DATOS => repartir(carga, salida),
            otro => salida.notas.push(format!("trama por un canal inesperado ({otro}): se descarta")),
        }
        Ok(true)
    }

    /// Los avisos del núcleo SDIO: buzón, flujo y tramas que esperan.
    fn atender_estado(&mut self, salida: &mut Recogido) -> Result<(), Fallo> {
        let estado = self.plano.leer32(self.registro(ESTADO_INT))?;
        if estado == u32::MAX {
            return Err(Fallo::ausente("el chip no contesta"));
        }
        let estado = estado & MASCARA_DEL_EQUIPO;
        if estado != 0 {
            self.plano.escribir32(self.registro(ESTADO_INT), estado)?;
        }
        if estado & (INT_CAMBIO_DE_FLUJO | INT_CONTROL_DE_FLUJO) != 0 {
            let ahora = self.plano.leer32(self.registro(ESTADO_INT))?;
            self.flujo_parado = ahora & INT_CONTROL_DE_FLUJO != 0;
        }
        if estado & INT_BUZON != 0 {
            let datos = self.plano.leer32(self.registro(DATOS_DEL_CHIP))?;
            self.plano.escribir32(self.registro(BUZON_AL_CHIP), RECIBIDO_INT)?;
            if datos & BUZON_NAK_ATENDIDO != 0 {
                self.esperando_nak = false;
            }
            if datos & BUZON_FLUJO != 0 {
                self.flujo_por_prioridad = (datos >> 24) as u8;
            }
            if datos & BUZON_DETENIDO != 0 && !self.detenido {
                self.detenido = true;
                salida.caido = Some(format!("el firmware se detuvo (buzón {datos:#010x}){}", self.donde_fallo()));
            }
        }
        // Las tramas se miran aunque el aviso no lo diga: uno puede perderse.
        if !self.esperando_nak && !self.detenido {
            for _ in 0..POR_PASADA {
                if !self.leer_trama(salida)? {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Lo que el firmware deja escrito al final de su memoria al caerse.
    fn donde_fallo(&self) -> String {
        let fin = self.chip.rambase.wrapping_add(self.chip.ramsize).wrapping_sub(4);
        let Ok(en) = self.plano.leer32(fin) else { return String::new() };
        let mut b = [0u8; 8];
        if en == 0 || self.plano.leer_memoria(en, &mut b).is_err() {
            return String::new();
        }
        format!(
            "\ninforme del firmware en {en:#x}: marcas {:#x}, volcado en {:#x}",
            wl::le32(&b, 0).unwrap_or(0),
            wl::le32(&b, 4).unwrap_or(0)
        )
    }

    fn pasada(&mut self, salida: &mut Recogido) {
        if let Err(f) = self.atender_estado(salida) {
            if f.causa != Causa::Ausente && !self.detenido {
                self.detenido = true;
                salida.caido = Some(f.en("atender al chip").texto);
            }
            return;
        }
        self.vaciar(salida);
    }

    fn parar(&mut self) {
        if self.f1().ausente() || self.despertar().is_err() {
            return;
        }
        let _ = self.plano.escribir32(self.registro(MASCARA_INT), 0);
        let _ = self.f2.deshabilitar();
        let _ = self.chip.preparar_carga(&self.plano);
        let _ = self.f1().escribir8(RELOJ, 0);
    }
}

/// Deja el reloj lento en marcha y reconoce el chip.
fn preparar_bus(plano: &Plano) -> Result<Chip, Fallo> {
    let f1 = plano.f1.as_ref();
    f1.habilitar(3000).map_err(|f| f.en("encender la función 1"))?;
    f1.fijar_bloque(64)?;
    let pedido = SIN_PEDIDOS_DEL_CHIP | PIDE_ALP;
    f1.escribir8(RELOJ, pedido)?;
    let leido = f1.leer8(RELOJ)?;
    if leido & !(HAY_ALP | HAY_HT) != pedido {
        return Err(Fallo::protocolo(format!("el control de reloj no se escribe: se puso {pedido:#04x} y dice {leido:#04x}")));
    }
    let mut visto = Ok(0);
    let listo = espera::hasta(1_000_000, || {
        visto = f1.leer8(RELOJ);
        visto.as_ref().map_or(true, |v| v & (HAY_ALP | HAY_HT) != 0)
    });
    let v = visto?;
    if !listo {
        return Err(Fallo::plazo(&format!("el reloj del chip (reloj {v:#04x})")));
    }
    f1.escribir8(RELOJ, SIN_PEDIDOS_DEL_CHIP | FORZAR_ALP)?;
    espera::pausa_us(65);
    f1.escribir8(RESISTENCIAS, 0)?;
    Chip::reconocer(plano)
}

/// Si el chip guarda y repone su estado al dormir (PMU 17 en adelante).
fn guarda_estado(placa: &dyn Placa, chip: &Chip) -> Result<bool, Fallo> {
    const CHIPCONTROL_DIR: u32 = 0x650;
    const CHIPCONTROL_DATO: u32 = 0x654;
    const RETENCION: u32 = 0x670;
    const SR_CONTROL0: u32 = 0x504;
    const SR_CONTROL1: u32 = 0x508;
    const PMU_EXT: u32 = 0x64C;
    const APAGA_MAC_O_LOGICA: u32 = 1 << 26 | 1 << 27;
    let pmu = chip.pmu(placa)?;
    if placa.leer32(pmu.base + comun::PMU_CAPACIDADES)? & 0xFF < 17 {
        return Ok(false);
    }
    let chipcontrol3 = |mascara: u32| -> Result<bool, Fallo> {
        placa.escribir32(pmu.base + CHIPCONTROL_DIR, 3)?;
        Ok(placa.leer32(pmu.base + CHIPCONTROL_DATO)? & mascara != 0)
    };
    let sin_apagados = || -> Result<bool, Fallo> { Ok(placa.leer32(pmu.base + RETENCION)? & APAGA_MAC_O_LOGICA == 0) };
    match chip.id {
        0x4354 | 0x4356 | 0x4345 | 43454 => chipcontrol3(1 << 2),
        0x4324 | 0x4335 | 0x4339 => chipcontrol3(u32::MAX),
        43430 | 43439 => Ok(placa.leer32(COMUN + SR_CONTROL1)? != 0),
        0x4355 | 0x4373 => Ok(placa.leer32(COMUN + SR_CONTROL0)? & 1 != 0),
        0x4359 | 43751 | 43752 | 43012 => sin_apagados(),
        _ => {
            if placa.leer32(pmu.base + PMU_EXT)? & (1 << 1) == 0 {
                return Ok(false);
            }
            sin_apagados()
        }
    }
}

/// Una trama de datos o de avisos: se le quita la cabecera BCDC.
fn repartir(d: &[u8], salida: &mut Recogido) {
    let Some(&[marcas, _, interfaz, desplazamiento]) = d.get(..4) else { return };
    if marcas >> 4 != 2 {
        return;
    }
    let Some(trama) = d.get(4 + usize::from(desplazamiento) * 4..) else { return };
    if trama.len() < 14 {
        return;
    }
    if eventos::es_aviso(trama) {
        salida.avisos.push(trama.to_vec());
    } else {
        salida.tramas.push((interfaz & 0x0F, trama.to_vec()));
    }
}

impl Transporte for Sdio {
    fn orden(&mut self, interfaz: u8, orden: u32, escribir: bool, datos: &[u8], respuesta: usize) -> Result<Vec<u8>, Fallo> {
        if self.detenido {
            return Err(Fallo::nuevo(Causa::Ausente, "el firmware está detenido"));
        }
        if datos.len() + 16 > MAX_ORDEN {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la orden {orden} no cabe: {} bytes", datos.len())));
        }
        self.despertar()?;
        let largo = datos.len().max(respuesta).min(MAX_ORDEN - 16);
        self.pedido = self.pedido.wrapping_add(1).max(1);
        let marcas = u32::from(self.pedido) << 16 | u32::from(interfaz & 0x0F) << 12 | if escribir { 0x02 } else { 0 };
        let mut m = Vec::with_capacity(16 + largo);
        m.extend_from_slice(&orden.to_le_bytes());
        m.extend_from_slice(&(largo as u32).to_le_bytes());
        m.extend_from_slice(&marcas.to_le_bytes());
        m.extend_from_slice(&0u32.to_le_bytes());
        m.extend_from_slice(datos);
        m.resize(16 + largo, 0);
        let plazo = (monotonico() as i64).saturating_add(PLAZO_ORDEN_NS);
        let mut recogido = Recogido::default();
        let mut enviada = false;
        self.respuesta = None;
        let resultado = loop {
            if !enviada && self.credito() {
                if let Err(f) = self.mandar(CANAL_CONTROL, &m) {
                    break Err(f);
                }
                enviada = true;
            }
            if let Err(f) = self.atender_estado(&mut recogido) {
                break Err(f);
            }
            if let Some(r) = self.respuesta.take() {
                let (Some(flags), Some(estado)) = (wl::le32(&r, 8), wl::le32(&r, 12)) else { continue };
                if enviada && flags >> 16 == u32::from(self.pedido) {
                    if flags & 0x01 != 0 {
                        break Err(Fallo::nuevo(
                            Causa::Rechazado,
                            format!("el firmware rechazó la orden {orden}: error {}", estado as i32),
                        ));
                    }
                    let hay = r.len().saturating_sub(16).min(respuesta);
                    break Ok(r.get(16..16 + hay).unwrap_or(&[]).to_vec());
                }
            }
            if self.detenido {
                break Err(Fallo::nuevo(Causa::Ausente, "el firmware se detuvo mientras atendía una orden"));
            }
            if monotonico() as i64 > plazo {
                break Err(Fallo::plazo(&format!(
                    "la respuesta a la orden {orden} (enviada: {enviada}, crédito {} de {})",
                    self.tx_seq, self.tx_max
                )));
            }
            espera::pausa_us(200);
        };
        // Lo que llegó mientras tanto se entrega en la pasada que sigue.
        self.pendiente.juntar(recogido);
        if !self.pendiente.vacio() {
            let _ = self.avisos.avisar(crate::transporte::AVISO_PENDIENTE, [0; 4]);
        }
        resultado
    }

    fn transmitir(&mut self, interfaz: u8, trama: &[u8], prioridad: u8, marca: u32) -> Result<(), ErrorTx> {
        if self.detenido || self.f1().ausente() {
            return Err(ErrorTx::Ausente);
        }
        if self.cola.len() >= MAX_COLA {
            return Err(ErrorTx::ColaLlena);
        }
        let mut datos = Vec::with_capacity(4 + trama.len());
        datos.extend_from_slice(&[0x20, prioridad & 7, interfaz & 0x0F, 0]);
        datos.extend_from_slice(trama);
        self.cola.push_back(PorSalir { datos, prioridad: prioridad & 7, marca });
        let mut recogido = Recogido::default();
        self.vaciar(&mut recogido);
        if !recogido.vacio() {
            self.pendiente.juntar(recogido);
            let _ = self.avisos.avisar(crate::transporte::AVISO_PENDIENTE, [0; 4]);
        }
        Ok(())
    }

    fn atender(&mut self, numero: u32, _id: u64, salida: &mut Recogido) {
        salida.juntar(core::mem::take(&mut self.pendiente));
        if self.detenido {
            return;
        }
        if let Err(f) = self.despertar() {
            salida.notas.push(f.texto);
        } else {
            self.pasada(salida);
        }
        if numero == AVISO_SDIO {
            for r in [self.plano.f1.confirmar_interrupcion(), self.f2.confirmar_interrupcion()] {
                if let Err(f) = r {
                    salida.notas.push(f.texto);
                }
            }
        }
    }

    fn revisar(&mut self, salida: &mut Recogido) {
        salida.juntar(core::mem::take(&mut self.pendiente));
        if self.detenido || self.f1().ausente() {
            return;
        }
        // Sin tráfico desde la revisión anterior, el chip se duerme.
        if !core::mem::take(&mut self.hubo_actividad) && self.cola.is_empty() {
            if let Err(f) = self.dormir() {
                salida.notas.push(f.texto);
            }
            return;
        }
        if !self.dormido {
            self.pasada(salida);
        }
    }

    fn sondear(&mut self, salida: &mut Recogido) {
        salida.juntar(core::mem::take(&mut self.pendiente));
        if self.detenido || self.f1().ausente() {
            return;
        }
        match self.despertar() {
            Ok(()) => self.pasada(salida),
            Err(f) => salida.notas.push(f.texto),
        }
    }

    fn modo_punto(&mut self, _interfaz: u8, _si: bool) {}

    fn soltar_destinos(&mut self, interfaz: Option<u8>) {
        // El byte 2 de la cabecera BCDC es la interfaz.
        self.cola.retain(|x| interfaz.is_some_and(|i| x.datos.get(2) != Some(&i)));
    }

    fn clm(&mut self) -> Option<(String, Vec<u8>)> {
        firmware::si_esta(&self.firmware, self.base, ".clm_blob")
    }

    fn reiniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.plano.f1.reiniciar().map_err(|f| f.en("volver a identificar la tarjeta"))?;
        self.plano.ventana.set(u32::MAX);
        self.chip = preparar_bus(&self.plano)?;
        self.cargar(diario)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if let Err(f) = self.plano.f1.mantener_encendida(true) {
            notas.push(f.en("pedir que la tarjeta siga con corriente").texto);
        }
        if let Err(f) = self.dormir() {
            notas.push(f.texto);
        }
        notas
    }

    fn reanudar(&mut self, diario: &mut Diario) -> Result<bool, Fallo> {
        self.plano.ventana.set(u32::MAX);
        // Si el firmware contesta, la tarjeta no perdió la corriente.
        if !self.detenido && self.despertar().is_ok() && self.orden(0, wl::VERSION, false, &[0; 4], 4).is_ok() {
            return Ok(false);
        }
        self.reiniciar(diario)?;
        Ok(true)
    }

    fn ausente(&self) -> bool {
        self.f1().ausente()
    }

    fn describir(&self) -> String {
        format!(
            "Broadcom SDIO {:04x}:{:04x}: {} rev {}, {} KiB de memoria, {} tramas en espera, {} perdidas{}",
            self.f1().fabricante(),
            self.f1().aparato(),
            self.chip.nombre(),
            self.chip.rev,
            self.chip.ramsize / 1024,
            self.cola.len(),
            self.perdidas,
            if self.dormido { ", dormido" } else { "" },
        )
    }
}

impl Drop for Sdio {
    fn drop(&mut self) {
        self.parar();
    }
}
