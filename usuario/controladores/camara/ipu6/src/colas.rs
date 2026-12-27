//! Las colas de mensajes entre el procesador y el firmware del IPU6: anillos de
//! fichas en memoria compartida, con sus índices en la memoria del núcleo del
//! firmware. También su arranque y su parada.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::{Dma, Registros, Tramos};
use controlador::{Fallo, espera};

use crate::mmu::Mmu;

const NUCLEO: usize = 0x21_0000;
const DATOS_NUCLEO: usize = 0x20_0000;
const ARRANCAR: u32 = 1 << 1;
const CORRER: u32 = 1 << 3;
const LISTO: u32 = 1 << 5;
const INVALIDAR_CACHE: u32 = 1 << 12;
/// En modo seguro el directorio está en la región reservada del propio firmware.
const DIRECTORIO_RESERVADO: u32 = 0x40;

// Registros de la memoria de datos del núcleo (índice × 4).
const R_PRUEBA: usize = 1;
const R_ORDEN: usize = 2;
const R_COLAS: u32 = 4;
// Parámetros de arranque en el buttress.
const P_CONFIGURACION: usize = 0x4000;
const P_ESTADO: usize = 0x4004;
const SIN_INICIAR: u32 = 0x57a7_e000;
const EN_MARCHA: u32 = 0x57a7_e001;
const ORDEN_NINGUNA: u32 = 0x57a7_f000;
const ORDEN_PARAR: u32 = 0x57a7_f001;

/// (fichas, bytes por ficha).
pub type Forma = (usize, usize);

#[derive(Clone, Copy)]
struct Cola {
    registro: usize,
    fichas: u32,
    ficha: usize,
    desde: usize,
}

pub struct Colas {
    memoria: Tramos,
    direccion: u32,
    entradas: Vec<Cola>,
    salidas: Vec<Cola>,
}

fn registro(n: usize) -> usize {
    DATOS_NUCLEO + n * 4
}

impl Colas {
    /// Reserva y describe las colas y la configuración particular del firmware.
    pub fn nuevas(dma: &Dma, mmu: &mut Mmu, entradas: &[Forma], salidas: &[Forma], particular: &[u8]) -> Result<Colas, Fallo> {
        const CONFIG: usize = 32;
        const DESCRIPTOR: usize = 32;
        let especifico = particular.len().next_multiple_of(8);
        let descriptores = (entradas.len() + salidas.len()) * DESCRIPTOR;
        // Cada cola tiene una ficha más, que queda siempre libre.
        let anillos: usize = entradas.iter().chain(salidas).map(|(n, f)| (n + 1) * f).sum();
        let total = CONFIG + descriptores + especifico + anillos;
        let memoria = dma.tramos(total)?;
        memoria.poner_cero(0, memoria.largo());
        let direccion = mmu.mapear(dma, memoria.tramos())?;

        let en = |d: usize| direccion.wrapping_add(d as u32);
        let particular_en = CONFIG + descriptores;
        let config = [
            0,
            entradas.len() as u32,
            salidas.len() as u32,
            en(CONFIG),
            en(CONFIG + entradas.len() * DESCRIPTOR),
            en(particular_en),
            particular.len() as u32,
        ];
        for (i, v) in config.iter().enumerate() {
            memoria.escribir(i * 4, *v);
        }
        memoria.copiar_a(particular_en, particular);

        let mut desde = particular_en + especifico;
        let mut indice = R_COLAS;
        let mut n = 0;
        let mut armar = |formas: &[Forma]| {
            let mut colas = Vec::with_capacity(formas.len());
            for &(fichas, ficha) in formas {
                let fichas = fichas + 1;
                let d = CONFIG + n * DESCRIPTOR;
                n += 1;
                // Descriptor: dirección del host (sin uso), la del IPU, fichas,
                // bytes por ficha y los registros de escritura y lectura.
                memoria.escribir(d + 8, en(desde));
                memoria.escribir(d + 12, fichas as u32);
                memoria.escribir(d + 16, ficha as u32);
                memoria.escribir(d + 20, indice);
                memoria.escribir(d + 24, indice + 1);
                colas.push(Cola { registro: indice as usize, fichas: fichas as u32, ficha, desde });
                indice += 2;
                desde += fichas * ficha;
            }
            colas
        };
        let e = armar(entradas);
        let s = armar(salidas);
        memoria.vaciar_cache(0, total);
        Ok(Colas { memoria, direccion, entradas: e, salidas: s })
    }

    /// Arranca el núcleo con estas colas y espera a que el firmware conteste.
    pub fn abrir(&self, r: &Registros) -> Result<(), Fallo> {
        r.cambiar32(NUCLEO, 0, INVALIDAR_CACHE);
        r.escribir32(DATOS_NUCLEO, DIRECTORIO_RESERVADO);
        r.escribir32(registro(R_PRUEBA), 0x5a5a_5a5a);
        if r.leer32(NUCLEO) & (LISTO | ARRANCAR) != LISTO {
            return Err(Fallo::protocolo(format!("el núcleo del IPU6 no está listo para arrancar ({:#x})", r.leer32(NUCLEO))));
        }
        r.escribir32(registro(R_ORDEN), ORDEN_NINGUNA);
        r.escribir32(P_ESTADO, SIN_INICIAR);
        r.escribir32(P_CONFIGURACION, self.direccion);
        r.escribir32(NUCLEO, ARRANCAR | CORRER | INVALIDAR_CACHE);
        if !espera::hasta(1_000_000, || r.leer32(P_ESTADO) == EN_MARCHA) {
            return Err(Fallo::protocolo(format!(
                "el firmware de captura del IPU6 no arrancó (estado {:#x}, núcleo {:#x})",
                r.leer32(P_ESTADO),
                r.leer32(NUCLEO)
            )));
        }
        Ok(())
    }

    pub fn cerrar(&self, r: &Registros) -> Result<(), Fallo> {
        if r.leer32(P_ESTADO) == EN_MARCHA {
            r.escribir32(registro(R_ORDEN), ORDEN_PARAR);
        }
        espera::exigir("que el firmware de captura del IPU6 pare", 1_000_000, || r.leer32(NUCLEO) & (LISTO | ARRANCAR) == LISTO)
    }

    fn indices(r: &Registros, c: &Cola) -> Option<(u32, u32)> {
        let escritura = r.leer32(registro(c.registro));
        let lectura = r.leer32(registro(c.registro) + 4);
        (escritura < c.fichas && lectura < c.fichas).then_some((escritura, lectura))
    }

    pub fn enviar(&self, r: &Registros, cola: usize, ficha: &[u8]) -> Result<(), Fallo> {
        let c = self.entradas.get(cola).filter(|c| c.ficha == ficha.len());
        let c = c.ok_or_else(|| Fallo::protocolo("cola de envío del IPU6 inexistente"))?;
        let (e, l) = Colas::indices(r, c).ok_or_else(|| Fallo::protocolo("índices de cola del IPU6 fuera de rango"))?;
        let siguiente = (e + 1) % c.fichas;
        if siguiente == l {
            return Err(Fallo::protocolo("la cola de órdenes del IPU6 está llena"));
        }
        let d = c.desde + e as usize * c.ficha;
        self.memoria.copiar_a(d, ficha);
        self.memoria.vaciar_cache(d, ficha.len());
        r.escribir32(registro(c.registro), siguiente);
        Ok(())
    }

    /// `true` si había una ficha y quedó en `ficha`.
    pub fn recibir(&self, r: &Registros, cola: usize, ficha: &mut [u8]) -> bool {
        let Some(c) = self.salidas.get(cola).filter(|c| c.ficha == ficha.len()) else { return false };
        let Some((e, l)) = Colas::indices(r, c) else { return false };
        if e == l {
            return false;
        }
        let d = c.desde + l as usize * c.ficha;
        self.memoria.vaciar_cache(d, ficha.len());
        self.memoria.copiar_de(d, ficha);
        r.escribir32(registro(c.registro) + 4, (l + 1) % c.fichas);
        true
    }
}
