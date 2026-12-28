//! El ancho de banda de la pantalla: cuánta memoria pide cada tubería, cuánta
//! le queda y con cuánta antelación tiene que pedir con urgencia para no
//! quedarse sin datos (las marcas de agua). Sin escalado y con 4 bytes por
//! píxel. Fuentes: `I-088`.

use controlador::familias::video::Modo;

use crate::mmio::Mmio;
use crate::tablas::Relojes;

/// Cómo está repartida la memoria entre canales.
const MC_SHARED_CHMAP: u32 = 0x0801;
const BYTES_POR_PIXEL: u64 = 4;
/// Lo que tarda el controlador de memoria, en ns.
const LATENCIA_MEMORIA_NS: u64 = 2000;
/// El búfer de pedidos de una tubería, en bytes.
const COLA_BYTES: u64 = 12288;

/// Cuántos canales de memoria hay.
pub fn canales(mmio: &Mmio) -> u32 {
    match mmio.leer(MC_SHARED_CHMAP) >> 12 & 0xf {
        1 => 2,
        2 => 4,
        3 => 8,
        4 => 3,
        5 => 6,
        6 => 10,
        7 => 12,
        8 => 16,
        _ => 1,
    }
}

/// La memoria y el motor con los que se cuenta: la memoria al reloj del
/// arranque, que no se cambia, y el motor al más bajo que la energía puede
/// poner. Con relojes más altos las marcas salen holgadas, nunca cortas.
#[derive(Clone, Copy, Debug)]
pub struct Memoria {
    pub canales: u32,
    pub motor_khz: u32,
    pub memoria_khz: u32,
}

impl Memoria {
    pub fn leer(mmio: &Mmio, relojes: &Relojes) -> Memoria {
        Memoria { canales: canales(mmio), motor_khz: relojes.motor_khz, memoria_khz: relojes.memoria_khz }
    }

    /// Lo que la memoria da en total, en MB/s, contando un 70 % de provecho.
    fn memoria_mb(&self) -> u64 {
        u64::from(self.canales) * 4 * u64::from(self.memoria_khz) * 7 / 10_000
    }

    /// La parte que la pantalla puede tomar sostenida: un 30 %.
    fn para_pantalla_mb(&self) -> u64 {
        u64::from(self.canales) * 4 * u64::from(self.memoria_khz) * 3 / 10_000
    }

    /// Lo que puede llegar a una tubería: lo menor entre la memoria, el camino
    /// de vuelta y los pedidos que caben en su reloj.
    fn disponible_mb(&self, pixel_khz: u64) -> u64 {
        let retorno = 32 * u64::from(self.motor_khz) * 8 / 10_000;
        let pedidos = 32 * pixel_khz * 8 / 10_000;
        self.memoria_mb().min(retorno).min(pedidos).max(1)
    }
}

/// Las marcas de una tubería.
#[derive(Clone, Copy, Debug)]
pub struct Marcas {
    /// Lo que dura una línea, en ns, como mucho 65535.
    pub linea: u32,
    /// Antelación con la que pedir con urgencia, en ns.
    pub urgencia: u32,
    /// Las tuberías caben holgadas en la memoria.
    pub holgada: bool,
}

/// Las marcas de la tubería que muestra `m`, habiendo `cabezas` encendidas.
pub fn marcas(memoria: &Memoria, m: &Modo, cabezas: usize) -> Marcas {
    let pixel = u64::from(m.reloj_khz.max(1));
    let cabezas = cabezas.max(1) as u64;
    let linea = (u64::from(m.h_total) * 1_000_000 / pixel).min(0xffff);
    let visible = u64::from(m.ancho) * 1_000_000 / pixel;
    let borrado = linea.saturating_sub(visible);
    let disponible = memoria.disponible_mb(pixel);

    // Lo que se puede tardar en atender: la memoria, los trozos de las demás
    // tuberías y sus punteros, y el paso por el bloque de pantalla.
    let trozo = 512 * 8 * 1000 / disponible;
    let puntero = 128 * 4 * 1000 / disponible;
    let latencia = LATENCIA_MEMORIA_NS + (cabezas + 1) * trozo + cabezas * puntero + 40_000_000 / pixel;
    // Si llenar el búfer de líneas tarda más que la parte visible, se suma lo
    // que sobra.
    let llenado = (disponible / cabezas)
        .min(COLA_BYTES * pixel / (LATENCIA_MEMORIA_NS + 512))
        .min(pixel * BYTES_POR_PIXEL / 1000)
        .max(1);
    let llenar_linea = 2 * u64::from(m.ancho) * BYTES_POR_PIXEL * 1000 / llenado;
    let urgencia = latencia + llenar_linea.saturating_sub(visible);

    let media = u64::from(m.ancho) * BYTES_POR_PIXEL * 1000 / linea.max(1);
    let holgada = media <= memoria.para_pantalla_mb() / cabezas
        && media <= disponible / cabezas
        // Con una línea de margen más el borrado se esconde la latencia.
        && urgencia <= linea + borrado;
    Marcas { linea: linea as u32, urgencia: urgencia.min(0xffff) as u32, holgada }
}
