//! El subsistema de entrada (ISYS): sus registros, los mensajes que entiende su
//! firmware y las causas de interrupción. Un flujo por cámara que captura a la
//! vez, con RAW10 empaquetado como llega por CSI-2.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::{Dma, Registros, Tramos};
use controlador::{Fallo, espera};

use crate::colas::{Colas, Forma};
use crate::mmu::Mmu;

const IRQ_SERIE: usize = 0x27_c000;
const I_FLANCO: usize = 0x00;
const I_MASCARA: usize = 0x04;
const I_ESTADO: usize = 0x08;
const I_BORRAR: usize = 0x0c;
const I_ENCENDER: usize = 0x10;
const I_NIVEL: usize = 0x14;
const IRQ_PROGRAMA_REGISTRO: usize = 0x27_c414;
const IRQ_PROGRAMA_MUX: usize = 0x27_c418;
const UMBRALES: usize = 0x27_c400;
/// Del firmware (bit 22) y de las dos mitades CSI.
const IRQ_FIRMWARE: u32 = 1 << 22;
const IRQ_DE_SERIE: u32 = IRQ_FIRMWARE | 1 << 2 | 1 << 3;

const ABRIR: u16 = 0;
const EMPEZAR_Y_CAPTURAR: u16 = 2;
const CAPTURAR: u16 = 3;
const VACIAR: u16 = 5;
const CERRAR: u16 = 6;

const R_ABIERTO: u8 = 0;
const R_EMPEZADO: u8 = 2;
const R_VACIADO: u8 = 5;
const R_CERRADO: u8 = 6;
pub const R_DATOS: u8 = 7;
pub const R_COMIENZO: u8 = 9;
/// El error que marca un cuadro que no cupo en la memoria a tiempo.
pub const DESBORDE: u32 = 8;

const RAW10: u8 = 21;
const TIPO_CSI_RAW10: u8 = 0x2b;

/// Cámaras que capturan a la vez: todos los chips declaran al menos 4 flujos.
pub const SIMULTANEAS: usize = 4;
/// La memoria de órdenes de cada flujo: su configuración y sus juegos.
const POR_FLUJO: usize = 8192;
/// Cola de envío del flujo 0 (antes van la de registros y la de dispositivo).
const COLA_FLUJO: usize = 2;
const COLA_RESPUESTA: usize = 1;
/// Juegos de búferes: uno por búfer, de 128 bytes, tras la página del flujo.
const JUEGO: usize = 128;
pub const MAXIMO_BUFERES: usize = 32;

pub struct Respuesta {
    pub juego: u64,
    pub direccion: u32,
    pub error: u32,
    pub detalle: u32,
    pub flujo: u8,
    pub tipo: u8,
}

/// Lo que cambia de un chip a otro en este subsistema.
#[derive(Clone, Copy)]
pub struct Chip {
    pub puertos: u8,
    /// Colas de flujo que hay que declarar al firmware.
    pub flujos: usize,
    pub cola_dispositivo: usize,
    pub tipo_sensor: u32,
    /// Base de las interrupciones de CSI.
    pub irq_csi: usize,
}

pub struct Flujo {
    pub puerto: u8,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
}

pub struct Entrada {
    colas: Colas,
    mensajes: Tramos,
    direccion: u32,
    chip: Chip,
    /// Respuestas de otros flujos que llegaron mientras se esperaba una.
    pendientes: Vec<Respuesta>,
}

fn irq_puertos(puertos: u8) -> u32 {
    (0..u32::from(puertos)).fold(0, |m, p| m | 3 << (4 * p))
}

impl Entrada {
    pub fn nueva(dma: &Dma, mmu: &mut Mmu, chip: Chip) -> Result<Entrada, Fallo> {
        let mut envio: Vec<Forma> = alloc::vec![(5, 16), (chip.cola_dispositivo, 16)];
        envio.resize(COLA_FLUJO + chip.flujos, (40, 16));
        let respuesta: [Forma; 2] = [(5, 12), (40, 48)];
        // Reparto de las 4096 páginas del búfer interno entre los flujos, y
        // cuántas colas hay de cada tipo (registros, dispositivo y flujos).
        let mut particular = [0u8; 88];
        let paginas = (128 * 32 / chip.flujos.max(1)) as u32;
        let cuentas = [1u32, 1, chip.flujos as u32, 1, 0, 1];
        let valores = (0..16).map(|i| if i < chip.flujos { paginas } else { 0 }).chain(cuentas);
        for (destino, v) in particular.chunks_exact_mut(4).zip(valores) {
            destino.copy_from_slice(&v.to_le_bytes());
        }
        let colas = Colas::nuevas(dma, mmu, &envio, &respuesta, &particular)?;
        let mensajes = dma.tramos(SIMULTANEAS * POR_FLUJO)?;
        mensajes.poner_cero(0, mensajes.largo());
        let direccion = mmu.mapear(dma, mensajes.tramos())?;
        Ok(Entrada { colas, mensajes, direccion, chip, pendientes: Vec::new() })
    }

    /// Programa los registros tras dar energía y arranca el firmware.
    pub fn abrir(&mut self, r: &Registros) -> Result<(), Fallo> {
        self.pendientes.clear();
        let csi = irq_puertos(self.chip.puertos);
        let b = self.chip.irq_csi;
        for d in [I_FLANCO, I_NIVEL, I_MASCARA, I_ENCENDER] {
            r.escribir32(b + d, csi);
        }
        r.escribir32(b + I_BORRAR, 0xf_ffff);
        r.escribir32(IRQ_SERIE + I_FLANCO, IRQ_DE_SERIE);
        r.escribir32(IRQ_SERIE + I_NIVEL, IRQ_DE_SERIE);
        r.escribir32(IRQ_SERIE + I_BORRAR, 0x1fff_ffff);
        r.escribir32(IRQ_SERIE + I_MASCARA, IRQ_DE_SERIE);
        r.escribir32(IRQ_SERIE + I_ENCENDER, IRQ_DE_SERIE);
        r.escribir32(IRQ_PROGRAMA_REGISTRO, 0);
        r.escribir32(IRQ_PROGRAMA_MUX, 0);
        for (i, umbral) in [6, 8, 2].into_iter().enumerate() {
            r.escribir32(UMBRALES + 4 * i, umbral);
        }
        self.colas.abrir(r)
    }

    pub fn cerrar(&self, r: &Registros) -> Result<(), Fallo> {
        r.escribir32(IRQ_SERIE + I_ENCENDER, 0);
        r.escribir32(self.chip.irq_csi + I_ENCENDER, 0);
        self.colas.cerrar(r)
    }

    /// Cuántos flujos se pueden abrir a la vez en este chip.
    pub fn simultaneas(&self) -> usize {
        self.chip.flujos.min(SIMULTANEAS)
    }

    fn enviar(&self, r: &Registros, flujo: usize, tipo: u16, carga: u32, marca: u64) -> Result<(), Fallo> {
        let mut f = [0u8; 16];
        f[0..8].copy_from_slice(&marca.to_le_bytes());
        f[8..12].copy_from_slice(&carga.to_le_bytes());
        f[12..14].copy_from_slice(&tipo.to_le_bytes());
        self.colas.enviar(r, COLA_FLUJO + flujo, &f)
    }

    pub fn respuesta(&self, r: &Registros) -> Option<Respuesta> {
        let mut f = [0u8; 48];
        if !self.colas.recibir(r, COLA_RESPUESTA, &mut f) {
            return None;
        }
        let u32_en = |en: usize| u32::from_le_bytes([f[en], f[en + 1], f[en + 2], f[en + 3]]);
        Some(Respuesta {
            juego: u64::from(u32_en(0)) | u64::from(u32_en(4)) << 32,
            direccion: u32_en(16),
            error: u32_en(24),
            detalle: u32_en(28),
            flujo: f[40],
            tipo: f[41],
        })
    }

    /// Espera la respuesta de una orden de `flujo`. Las de los demás flujos se
    /// guardan para `atender`; las otras de este se descartan.
    fn esperar(&mut self, r: &Registros, flujo: usize, tipo: u8, que: &str) -> Result<(), Fallo> {
        let mut llegada = None;
        let mut ajenas = Vec::new();
        espera::hasta(2_000_000, || {
            while let Some(p) = self.respuesta(r) {
                if usize::from(p.flujo) != flujo {
                    if ajenas.len() < 4 * MAXIMO_BUFERES {
                        ajenas.push(p);
                    }
                } else if p.tipo == tipo {
                    llegada = Some((p.error, p.detalle));
                    return true;
                }
            }
            false
        });
        self.pendientes.append(&mut ajenas);
        match llegada {
            Some((0, _)) => Ok(()),
            Some((e, d)) => Err(Fallo::protocolo(format!("el firmware del IPU6 dio el error {e} ({d}) al {que}"))),
            None => Err(Fallo::plazo(que)),
        }
    }

    pub fn hay_pendientes(&self) -> bool {
        !self.pendientes.is_empty()
    }

    /// Las respuestas guardadas mientras se esperaba la de otro flujo.
    pub fn pendientes(&mut self) -> Vec<Respuesta> {
        core::mem::take(&mut self.pendientes)
    }

    /// Configura el flujo `n`: de un puerto CSI-2 a memoria, sin proceso.
    pub fn abrir_flujo(&mut self, r: &Registros, n: usize, f: &Flujo) -> Result<(), Fallo> {
        let mut c = [0u8; 376];
        let mut poner = |en: usize, v: u32| c[en..en + 4].copy_from_slice(&v.to_le_bytes());
        // Entrada: tamaño; tipo de dato, sin la cabecera larga, 10 bits y
        // ningún tipo sustituto (0x40).
        poner(16, f.ancho);
        poner(20, f.alto);
        poner(24, u32::from_le_bytes([TIPO_CSI_RAW10, 1, 10, 0x40]));
        // Salida: tamaño, bytes por línea, sin reordenar píxeles (0xe4).
        poner(80, f.ancho);
        poner(84, f.alto);
        poner(88, f.paso);
        poner(116, 0xe4);
        poner(120, 0xe4);
        // Avisar, de la entrada 0, por el camino MIPI, en RAW10 y con la caché al día.
        poner(124, u32::from_le_bytes([1, 0, 0, RAW10]));
        poner(128, u32::from_le_bytes([0, 0, 1, 0]));
        poner(132, self.chip.tipo_sensor);
        // Una entrada y una salida.
        poner(364, u32::from_le_bytes([1, 1, 0, 0]));
        // Puerto de origen, canal virtual 0.
        poner(368, u32::from_le_bytes([0, 0, f.puerto, 0]));
        let desde = n * POR_FLUJO;
        self.mensajes.copiar_a(desde, &c);
        self.mensajes.vaciar_cache(desde, c.len());
        self.enviar(r, n, ABRIR, self.direccion.wrapping_add(desde as u32), 1)?;
        self.esperar(r, n, R_ABIERTO, "abrir el flujo")
    }

    /// Prepara el juego del búfer `indice` del flujo `n`, que el IPU ve en `bufer`.
    pub fn preparar_juego(&mut self, n: usize, indice: usize, bufer: u32) {
        if n >= SIMULTANEAS || indice >= MAXIMO_BUFERES {
            return;
        }
        let mut j = [0u8; 96];
        j[0..8].copy_from_slice(&(indice as u64 + 1).to_le_bytes());
        j[8..12].copy_from_slice(&bufer.to_le_bytes());
        // Avisar al comenzar el cuadro y al aceptar la captura.
        j[80] = 1;
        j[82] = 1;
        j[84] = 1;
        let d = n * POR_FLUJO + 4096 + indice * JUEGO;
        self.mensajes.copiar_a(d, &j);
        self.mensajes.vaciar_cache(d, j.len());
    }

    fn juego(&self, n: usize, indice: usize) -> (u32, u64) {
        (self.direccion.wrapping_add((n * POR_FLUJO + 4096 + indice * JUEGO) as u32), indice as u64 + 1)
    }

    /// Empieza el flujo con su primer búfer.
    pub fn empezar(&mut self, r: &Registros, n: usize, indice: usize) -> Result<(), Fallo> {
        let (carga, marca) = self.juego(n, indice);
        self.enviar(r, n, EMPEZAR_Y_CAPTURAR, carga, marca)?;
        self.esperar(r, n, R_EMPEZADO, "empezar la captura")
    }

    pub fn capturar(&self, r: &Registros, n: usize, indice: usize) -> Result<(), Fallo> {
        let (carga, marca) = self.juego(n, indice);
        self.enviar(r, n, CAPTURAR, carga, marca)
    }

    pub fn vaciar(&mut self, r: &Registros, n: usize) -> Result<(), Fallo> {
        self.enviar(r, n, VACIAR, 0, 0)?;
        self.esperar(r, n, R_VACIADO, "vaciar el flujo")
    }

    pub fn cerrar_flujo(&mut self, r: &Registros, n: usize) -> Result<(), Fallo> {
        self.enviar(r, n, CERRAR, 0, 0)?;
        self.esperar(r, n, R_CERRADO, "cerrar el flujo")
    }

    /// Atiende las causas: llama a `puerto` por cada puerto CSI con algo y
    /// devuelve las respuestas del firmware.
    pub fn atender(&self, r: &Registros, mut puerto: impl FnMut(u8)) -> Vec<Respuesta> {
        let mut respuestas = Vec::new();
        let b = self.chip.irq_csi;
        let csi_propias = irq_puertos(self.chip.puertos);
        let mut csi = r.leer32(b + I_ESTADO);
        let mut serie = r.leer32(IRQ_SERIE + I_ESTADO);
        // Con el aviso del firmware tapado, lo que llegue mientras tanto vuelve
        // a disparar al destaparlo.
        r.escribir32(IRQ_SERIE + I_MASCARA, IRQ_DE_SERIE & !IRQ_FIRMWARE);
        for _ in 0..16 {
            r.escribir32(b + I_BORRAR, csi);
            r.escribir32(IRQ_SERIE + I_BORRAR, serie);
            for p in 0..self.chip.puertos {
                if csi & (3 << (4 * u32::from(p))) != 0 {
                    puerto(p);
                }
            }
            r.escribir32(IRQ_PROGRAMA_REGISTRO, 0);
            while respuestas.len() < 4 * MAXIMO_BUFERES {
                let Some(p) = self.respuesta(r) else { break };
                respuestas.push(p);
            }
            csi = r.leer32(b + I_ESTADO);
            serie = r.leer32(IRQ_SERIE + I_ESTADO);
            if csi & csi_propias == 0 && serie & IRQ_FIRMWARE == 0 {
                break;
            }
        }
        r.escribir32(IRQ_SERIE + I_MASCARA, IRQ_DE_SERIE);
        respuestas
    }
}
