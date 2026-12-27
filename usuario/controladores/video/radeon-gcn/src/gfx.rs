//! La cola gráfica: el RLC y el procesador de órdenes (PFP, ME y CE) de GCN 1 a
//! 4 (`gfx_v6_0.c`, `gfx_v7_0.c`, `gfx_v8_0.c`). Por ella van el dibujo y el
//! cómputo de los programas. En Southern y Sea Islands el microcódigo se carga
//! por registros; en Volcanic Islands y Polaris lo carga antes el SMU.
//!
//! No se arranca el MEC (colas de cómputo aparte), ni el ahorro de energía del
//! bloque, ni se escriben los valores de fábrica por chip ni las tablas de
//! mosaico: las superficies de los programas van lineales.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, Firmware, espera, pci::dma};

use crate::chip::{Chip, Familia};
use crate::memoria::{Bloque, Gmc};
use crate::microcodigo::Microcodigo;

/// Palabras del anillo (potencia de dos).
const ANILLO: u32 = 16384;
/// Detrás del anillo: el número de la última tanda y la lectura del CP.
const VALLA: usize = ANILLO as usize * 4;
const LECTURA: usize = VALLA + 256;
/// El CP lee el anillo de a tantas palabras.
const BLOQUE: usize = 256;
const PLAZO_ARRANQUE_US: u64 = 2_000_000;

const GRBM_SOFT_RESET: u32 = 0x2008;
/// CP, lo gráfico y, de Sea Islands en adelante, CPF, CPC y CPG.
const REINICIO_SI: u32 = 1 | 1 << 16;
const REINICIO_CI: u32 = 1 | 1 << 16 | 1 << 17 | 1 << 18 | 1 << 19;
const REINICIO_RLC: u32 = 1 << 2;
const CP_ME_CNTL: u32 = 0x21b6;
/// CE, PFP y ME detenidos.
const CP_DETENIDO: u32 = 1 << 24 | 1 << 26 | 1 << 28;
const CP_RB0_BASE: u32 = 0x3040;
const CP_RB0_CNTL: u32 = 0x3041;
const CP_RB0_RPTR_ADDR: u32 = 0x3043;
const CP_RB0_RPTR_ADDR_HI: u32 = 0x3044;
const CP_RB0_WPTR: u32 = 0x3045;
const CP_RB0_BASE_HI: u32 = 0x30b1;
const CP_DEVICE_ID: u32 = 0x304b;
const CP_ENDIAN_SWAP: u32 = 0x3050;
const CP_RB_VMID: u32 = 0x3051;
const CP_MAX_CONTEXT: u32 = 0x30ae;
const CP_RB_WPTR_DELAY: u32 = 0x21c1;
const RB_RPTR_WR_ENA: u32 = 1 << 31;
/// Sin caché (`MTYPE` 3) en el anillo de Volcanic Islands, y su mínimo de
/// órdenes por delante.
const RB_DE_VI: u32 = 3 << 15 | 1 << 22;
const CP_PFP_UCODE_ADDR: u32 = 0x3054;
const CP_PFP_UCODE_DATA: u32 = 0x3055;
const CP_ME_RAM_WADDR: u32 = 0x3057;
const CP_ME_RAM_DATA: u32 = 0x3058;
const CP_CE_UCODE_ADDR: u32 = 0x305a;
const CP_CE_UCODE_DATA: u32 = 0x305b;
const RLC_ENCENDIDO: u32 = 1;
/// El contexto cuyos registros propios se ven (bits 4 a 7).
const SRBM_GFX_CNTL: u32 = 0x0391;
const SH_MEM_BASES: u32 = 0x230a;
const SH_MEM_APE1_BASE: u32 = 0x230b;
const SH_MEM_APE1_LIMIT: u32 = 0x230c;
const SH_MEM_CONFIG: u32 = 0x230d;
/// Accesos sin alinear (`ALIGNMENT_MODE` 3), cuyo campo se corrió un bit en
/// Volcanic Islands.
const SIN_ALINEAR_CI: u32 = 3 << 2;
const SIN_ALINEAR_VI: u32 = 3 << 3;
/// Escrituras a todos los bloques de sombreadores a la vez.
const TODOS_LOS_BLOQUES: u32 = 1 << 29 | 1 << 30 | 1 << 31;

// Órdenes PM4 (`sid.h`, `cikd.h`).
const P_BASE_DE_TABLA: u32 = 0x11;
const P_CORRER_IB: u32 = 0x3f;
const P_SINCRONIZAR: u32 = 0x43;
const P_ARRANCAR_ME: u32 = 0x44;
const P_FIN_DE_TUBERIA: u32 = 0x47;
/// Cachés de texturas, de constantes y de instrucciones.
const INVALIDAR: u32 = 1 << 22 | 1 << 23 | 1 << 27 | 1 << 29;
/// `CACHE_FLUSH_AND_INV_TS_EVENT` como suceso de fin de tubería.
const SUCESO_FIN: u32 = 20 | 5 << 8;
const EOP_CACHES_CI: u32 = 1 << 16 | 1 << 17;
const EOP_ESCRIBIR_L2_VI: u32 = 1 << 15;
const DATO_DE_32: u32 = 1 << 29;

/// La cabecera de un paquete de tipo 3 con `cuerpo` palabras detrás.
pub fn paquete(orden: u32, cuerpo: usize) -> u32 {
    3 << 30 | (cuerpo as u32 - 1) << 16 | orden << 8
}

/// La palabra que no hace nada.
pub fn nada(familia: Familia) -> u32 {
    if familia == Familia::Si { 0x8000_0000 } else { 0xffff_1000 }
}

fn poner(v: &mut Vec<u32>, orden: u32, cuerpo: &[u32]) {
    v.push(paquete(orden, cuerpo.len()));
    v.extend_from_slice(cuerpo);
}

/// El microcódigo que se carga por registros (Southern y Sea Islands).
struct PorRegistros {
    rlc: Microcodigo,
    pfp: Microcodigo,
    ce: Microcodigo,
    me: Microcodigo,
}

pub struct Grafica {
    familia: Familia,
    bloque: Bloque,
    propio: Option<PorRegistros>,
    escritura: u32,
    ocupadas: u32,
    emitida: u32,
}

impl Grafica {
    pub fn nueva(gmc: &mut Gmc, firmware: &Firmware, chip: Chip) -> Result<Grafica, Fallo> {
        let familia = chip.familia();
        let propio = if familia == Familia::Vi {
            None
        } else {
            Some(PorRegistros {
                rlc: Microcodigo::leer(firmware, chip, "rlc")?,
                pfp: Microcodigo::leer(firmware, chip, "pfp")?,
                ce: Microcodigo::leer(firmware, chip, "ce")?,
                me: Microcodigo::leer(firmware, chip, "me")?,
            })
        };
        let bloque = gmc.reservar_sistema(u64::from(ANILLO) * 4 + 4096)?;
        Ok(Grafica { familia, bloque, propio, escritura: 0, ocupadas: 0, emitida: 0 })
    }

    /// `RLC_CNTL` se mudó en Volcanic Islands.
    fn rlc_cntl(&self) -> u32 {
        if self.familia == Familia::Vi { 0xec00 } else { 0x30c0 }
    }

    pub fn detener(&mut self, gmc: &Gmc) {
        gmc.mmio.escribir(CP_ME_CNTL, CP_DETENIDO);
        gmc.mmio.escribir(self.rlc_cntl(), 0);
        espera::pausa_us(50);
    }

    fn pulsar_reinicio(gmc: &Gmc, bits: u32) {
        let m = &gmc.mmio;
        m.cambiar(GRBM_SOFT_RESET, 0, bits);
        let _ = m.leer(GRBM_SOFT_RESET);
        espera::pausa_us(50);
        m.cambiar(GRBM_SOFT_RESET, bits, 0);
        let _ = m.leer(GRBM_SOFT_RESET);
        espera::pausa_us(50);
    }

    fn cargar_por_registros(&self, gmc: &Gmc) {
        let Some(u) = &self.propio else { return };
        let m = &gmc.mmio;
        // El RLC de Sea Islands cambió de puerto de carga.
        let (direccion, dato, version) = match self.familia {
            Familia::Si => (0x30cb, 0x30cc, 0),
            _ => (0x30e2, 0x30e3, u.rlc.version),
        };
        m.escribir(direccion, 0);
        for (n, palabra) in u.rlc.palabras().enumerate() {
            if self.familia == Familia::Si {
                m.escribir(direccion, n as u32);
            }
            m.escribir(dato, palabra);
        }
        m.escribir(direccion, version);
        for (ucode, direccion, dato) in [
            (&u.pfp, CP_PFP_UCODE_ADDR, CP_PFP_UCODE_DATA),
            (&u.ce, CP_CE_UCODE_ADDR, CP_CE_UCODE_DATA),
            (&u.me, CP_ME_RAM_WADDR, CP_ME_RAM_DATA),
        ] {
            m.escribir(direccion, 0);
            for palabra in ucode.palabras() {
                m.escribir(dato, palabra);
            }
            m.escribir(direccion, if self.familia == Familia::Si { 0 } else { ucode.version });
        }
    }

    /// Arranca el RLC y el CP, pone el anillo y comprueba que conteste. En
    /// Volcanic Islands el SMU ya tiene que haber cargado el microcódigo.
    pub fn encender(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        self.detener(gmc);
        Grafica::pulsar_reinicio(gmc, REINICIO_RLC);
        self.cargar_por_registros(gmc);
        let m = &gmc.mmio;
        let grbm_gfx_index = if self.familia == Familia::Si { 0x200b } else { 0xc200 };
        m.escribir(grbm_gfx_index, TODOS_LOS_BLOQUES);
        if self.familia != Familia::Si {
            // Cada contexto tiene la suya: sin segunda apertura.
            let modo = if self.familia == Familia::Vi { SIN_ALINEAR_VI } else { SIN_ALINEAR_CI };
            for vmid in 0..16u32 {
                m.escribir(SRBM_GFX_CNTL, vmid << 4);
                m.escribir(SH_MEM_CONFIG, modo);
                m.escribir(SH_MEM_APE1_BASE, 1);
                m.escribir(SH_MEM_APE1_LIMIT, 0);
                m.escribir(SH_MEM_BASES, 0);
            }
            m.escribir(SRBM_GFX_CNTL, 0);
        }
        m.escribir(self.rlc_cntl(), RLC_ENCENDIDO);
        espera::pausa_us(50);

        let Some(t) = self.bloque.tramos() else {
            return Err(Fallo::protocolo("el anillo gráfico no está en memoria del sistema"));
        };
        t.poner_cero(0, VALLA + 4096);
        dma::publicar();
        self.escritura = 0;
        self.ocupadas = 0;
        self.emitida = 0;
        // Semáforos sin plazo.
        let espera_de_semaforo = if self.familia == Familia::Si { 0x216f } else { 0xc06f };
        m.escribir(espera_de_semaforo, 0);
        m.escribir(CP_RB_WPTR_DELAY, 0);
        m.escribir(CP_RB_VMID, 0);
        // Sin copia en memoria de los registros de borrador.
        let borrador = if self.familia == Familia::Si { 0x2150 } else { 0xc050 };
        m.escribir(borrador, 0);
        if self.familia != Familia::Si {
            m.escribir(CP_MAX_CONTEXT, 7);
            m.escribir(CP_ENDIAN_SWAP, 0);
            m.escribir(CP_DEVICE_ID, 1);
        }
        // Tamaño del anillo y de cada cuánto escribe su lectura, en 8 bytes.
        let largo = (ANILLO / 2).trailing_zeros();
        let control = match self.familia {
            Familia::Vi => largo | (largo - 2) << 8 | RB_DE_VI,
            _ => largo | (4096u32 / 8).trailing_zeros() << 8,
        };
        m.escribir(CP_RB0_CNTL, control);
        m.escribir(CP_RB0_CNTL, control | RB_RPTR_WR_ENA);
        m.escribir(CP_RB0_WPTR, 0);
        let lectura = self.bloque.direccion + LECTURA as u64;
        m.escribir(CP_RB0_RPTR_ADDR, lectura as u32);
        m.escribir(CP_RB0_RPTR_ADDR_HI, (lectura >> 32) as u32 & 0xff);
        espera::pausa_ms(1);
        m.escribir(CP_RB0_CNTL, control);
        m.escribir(CP_RB0_BASE, (self.bloque.direccion >> 8) as u32);
        if self.familia != Familia::Si {
            m.escribir(CP_RB0_BASE_HI, (self.bloque.direccion >> 40) as u32);
        }
        m.escribir(CP_ME_CNTL, 0);
        espera::pausa_us(50);

        let mut primero = Vec::new();
        if self.familia == Familia::Si {
            // Ocho contextos de estado y el aparato 1.
            poner(&mut primero, P_ARRANCAR_ME, &[1, 0, 7, 1 << 16, 0, 0]);
        }
        // Reparto de la memoria del motor de constantes.
        let particiones = if self.familia == Familia::Si { [0xc000, 0xe000] } else { [0x8000, 0x8000] };
        poner(&mut primero, P_BASE_DE_TABLA, &[3, particiones[0], particiones[1]]);
        let prueba = self.mandar(gmc, &primero)?;
        self.esperar(gmc, prueba, PLAZO_ARRANQUE_US).map_err(|f| {
            Fallo::nuevo(f.causa, format!("el procesador de órdenes no contesta después de encenderlo: {}", f.texto))
        })
    }

    /// Reinicia la parte gráfica colgada y la vuelve a encender. Lo que estaba en
    /// el anillo se pierde.
    pub fn reiniciar(&mut self, gmc: &Gmc) -> Result<(), Fallo> {
        self.detener(gmc);
        Grafica::pulsar_reinicio(gmc, if self.familia == Familia::Si { REINICIO_SI } else { REINICIO_CI });
        self.encender(gmc)
    }

    fn leida(&self) -> u32 {
        self.bloque.tramos().map_or(0, |t| t.leer32(VALLA))
    }

    pub fn hecha(&self, numero: u32) -> bool {
        // Los números dan la vuelta.
        self.leida().wrapping_sub(numero) < 1 << 31
    }

    pub fn ultima(&self) -> u32 {
        self.emitida
    }

    pub fn esperar(&self, gmc: &Gmc, numero: u32, plazo_us: u64) -> Result<(), Fallo> {
        if !espera::hasta(plazo_us, || self.hecha(numero)) {
            return Err(Fallo::nuevo(
                Causa::PlazoVencido,
                format!("la cola gráfica no llegó a la tanda {numero} (va por la {})", self.leida()),
            ));
        }
        dma::recoger();
        gmc.invalidar_hdp();
        Ok(())
    }

    /// El fin de una tanda: vacía las cachés y escribe su número.
    fn marca(&self, v: &mut Vec<u32>, numero: u32) {
        let valla = self.bloque.direccion + VALLA as u64;
        let (baja, alta) = (valla as u32 & !3, (valla >> 32) as u32 & 0xffff);
        match self.familia {
            Familia::Si => {
                // Aquí el suceso no saca de L2 lo que escribieron los sombreadores.
                poner(v, P_SINCRONIZAR, &[INVALIDAR, u32::MAX, 0, 10]);
                poner(v, P_FIN_DE_TUBERIA, &[SUCESO_FIN, baja, alta | DATO_DE_32, numero, 0]);
            }
            Familia::Ci | Familia::Vi => {
                let mut suceso = SUCESO_FIN | EOP_CACHES_CI;
                if self.familia == Familia::Vi {
                    suceso |= EOP_ESCRIBIR_L2_VI;
                }
                // El vaciado de cachés necesita un primer suceso de adorno.
                let antes = numero.wrapping_sub(1);
                poner(v, P_FIN_DE_TUBERIA, &[suceso, baja, alta | DATO_DE_32, antes, 0]);
                poner(v, P_FIN_DE_TUBERIA, &[suceso, baja, alta | DATO_DE_32, numero, 0]);
            }
        }
    }

    fn mandar(&mut self, gmc: &Gmc, paquetes: &[u32]) -> Result<u32, Fallo> {
        let numero = self.emitida.wrapping_add(1);
        let mut palabras = Vec::from(paquetes);
        self.marca(&mut palabras, numero);
        palabras.resize(palabras.len().next_multiple_of(BLOQUE), nada(self.familia));
        let cuantas = palabras.len() as u32;
        if cuantas > ANILLO / 2 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una tanda de {cuantas} palabras no cabe en el anillo")));
        }
        if self.hecha(self.emitida) {
            self.ocupadas = 0;
        } else if self.ocupadas + cuantas > ANILLO - BLOQUE as u32 {
            self.esperar(gmc, self.emitida, PLAZO_ARRANQUE_US)?;
            self.ocupadas = 0;
        }
        let Some(t) = self.bloque.tramos() else {
            return Err(Fallo::protocolo("el anillo gráfico no está en memoria del sistema"));
        };
        for &palabra in &palabras {
            t.escribir32(self.escritura as usize * 4, palabra);
            self.escritura = (self.escritura + 1) % ANILLO;
        }
        self.ocupadas += cuantas;
        self.emitida = numero;
        dma::publicar();
        gmc.vaciar_hdp();
        gmc.mmio.escribir(CP_RB0_WPTR, self.escritura);
        Ok(numero)
    }

    /// Lanza las órdenes de un programa: `palabras` palabras en `direccion` del
    /// espacio del contexto `vmid`.
    pub fn ordenar(&mut self, gmc: &Gmc, direccion: u64, palabras: u32, vmid: u32) -> Result<u32, Fallo> {
        let mut v = Vec::new();
        // Lo que el procesador escribió desde el trabajo anterior.
        poner(&mut v, P_SINCRONIZAR, &[INVALIDAR, u32::MAX, 0, 10]);
        poner(&mut v, P_CORRER_IB, &[direccion as u32 & !3, (direccion >> 32) as u32 & 0xffff, palabras | vmid << 24]);
        self.mandar(gmc, &v)
    }
}

/// Registros de vértices que un programa puede escribir fuera de su contexto:
/// tipo de primitiva, tipo de índice y cuántas instancias.
const DE_CONFIGURACION_SI: [u32; 3] = [0x2256, 0x2257, 0x225d];
const DE_USUARIO_CI: [u32; 3] = [0xc242, 0xc243, 0xc24d];

/// Revisa las órdenes de un programa para la cola gráfica. Solo se admiten
/// paquetes de tipo 3 que dibujan, despachan, esperan o escriben en memoria, y
/// escrituras de registros de contexto, de sombreadores y los tres de vértices:
/// nada que lance otras órdenes, cargue registros desde memoria ni toque lo que
/// es de todos.
pub fn revisar(familia: Familia, palabras: &[u32]) -> Result<(), Fallo> {
    let mut i = 0usize;
    while let Some(&cabecera) = palabras.get(i) {
        let mal = move |porque: &str| {
            Fallo::nuevo(Causa::Argumento, format!("la orden {cabecera:#010x} de la palabra {i} {porque}"))
        };
        if cabecera == nada(familia) || cabecera == 0x8000_0000 {
            i += 1;
            continue;
        }
        if cabecera >> 30 != 3 || cabecera & 0xfc != 0 {
            return Err(mal("no es un paquete de tipo 3"));
        }
        let largo = (cabecera >> 16 & 0x3fff) as usize + 1;
        let Some(cuerpo) = palabras.get(i + 1..i + 1 + largo) else {
            return Err(mal("está cortada"));
        };
        let orden = cabecera >> 8 & 0xff;
        let primera = cuerpo[0];
        let permitida = match orden {
            // Nada, despachos, dibujos, índices, sincronizar y sucesos.
            0x10 | 0x13 | 0x15 | 0x16 | 0x24..=0x27 | 0x2a | 0x2d | 0x2f | 0x42 | 0x43 | 0x46 | 0x47 => true,
            // Control de contexto, sin pedir cargas desde memoria.
            0x28 => cuerpo.iter().all(|&p| p & 0x7fff_ffff == 0),
            // Solo la base de los dibujos y despachos indirectos.
            0x11 => primera == 1,
            0x58 => familia != Familia::Si,
            // Escribir datos: solo a memoria.
            0x37 => matches!(primera >> 8 & 0xf, 1 | 2 | 5),
            // Esperar un valor: de memoria y sin escribir.
            0x3c => primera & 1 << 4 != 0 && primera & 3 << 6 == 0,
            // Registros de contexto y de sombreadores, dentro de su tramo.
            0x69 | 0x76 => primera & 0x0fff_0000 == 0 && (primera & 0xffff) as usize + largo - 1 <= 0x400,
            0x68 => familia == Familia::Si && largo == 2 && DE_CONFIGURACION_SI.contains(&(0x2000u32.wrapping_add(primera))),
            0x79 => {
                familia != Familia::Si && largo == 2 && DE_USUARIO_CI.contains(&(0xc000u32.wrapping_add(primera & 0xffff)))
            }
            _ => false,
        };
        if !permitida {
            return Err(mal("no se le admite a un programa"));
        }
        i += 1 + largo;
    }
    Ok(())
}
