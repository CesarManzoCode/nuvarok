//! El aparato VMCI (15ad:0740): registros por puertos de E/S y datagramas. Los
//! datos, en I-084.

use alloc::format;
use alloc::vec::Vec;
use core::arch::asm;

use biblioteca as nv;
use controlador::pci::Capacidades;
use controlador::{Con, Fallo};

const CONTROL: u16 = 0x04;
const CAUSA: u16 = 0x08;
const MASCARA: u16 = 0x0c;
const SALIDA: u16 = 0x10;
const ENTRADA: u16 = 0x14;
const RASGOS: u16 = 0x18;
const RESULTADO: u16 = 0x1c;

const CONTROL_REINICIAR: u32 = 1;
const CONTROL_HABILITAR: u32 = 2;
const CON_DATAGRAMAS: u32 = 1 << 2;
const CON_PAGINAS_64: u32 = 1 << 4;
pub const CAUSA_DATAGRAMA: u32 = 1;

/// El anfitrión (hipervisor) como destino.
const HIPERVISOR: u32 = 0;
/// Remitente sin identidad, para las hiperllamadas.
const ANONIMO: (u32, u32) = (u32::MAX, u32::MAX);
const INVALIDO: u32 = u32::MAX;

const CONSULTAR_RECURSOS: u32 = 0;
const PEDIR_CID: u32 = 1;
pub const PAR_DE_COLAS: u32 = 10;
pub const SOLTAR_COLAS: u32 = 11;
/// El recurso al que llegan los sucesos del hipervisor.
pub const SUCESOS: u32 = 0;

const CABECERA: usize = 24;
const PAGINA: usize = 4096;
/// El datagrama más grande que admite el aparato.
const MAXIMO: usize = 17 * PAGINA;
/// Lo más que se lee de una vez antes de dejar lugar a otra cosa.
const MAX_DATAGRAMAS: usize = 256;

pub struct Datagrama {
    /// (contexto, recurso).
    pub origen: (u32, u32),
    pub destino: (u32, u32),
    pub carga: Vec<u8>,
}

pub struct Vmci {
    base: u16,
    pub paginas_64: bool,
    bufer: Vec<u8>,
}

/// La base de puertos del BAR 0, ya habilitada para este proceso.
fn base_de(aparato: &nv::manija::Aparato) -> Result<u16, Fallo> {
    let bar = Capacidades::de(aparato).leer32(0x10)?;
    let base = bar & 0xfffc;
    if bar & 1 == 0 || base == 0 {
        return Err(Fallo::protocolo(&format!("el BAR 0 de VMCI no son puertos de E/S: {:#010x}", bar)));
    }
    // El núcleo habilita los puertos del BAR al pedirlo.
    let (memoria, tamano) = aparato.bar(0).con("AparatoBar(0)")?;
    if memoria.is_some() || tamano < 0x20 {
        return Err(Fallo::protocolo(&format!("el BAR 0 de VMCI mide {:#x}", tamano)));
    }
    Ok(base as u16)
}

impl Vmci {
    pub fn nuevo(aparato: &nv::manija::Aparato) -> Result<Vmci, Fallo> {
        let mut v = Vmci { base: base_de(aparato)?, paginas_64: false, bufer: Vec::new() };
        v.bufer.try_reserve_exact(MAXIMO).map_err(|_| Fallo::protocolo("sin memoria para los datagramas de VMCI"))?;
        v.bufer.resize(MAXIMO, 0);
        Ok(v)
    }

    fn leer32(&self, r: u16) -> u32 {
        let v: u32;
        // SEGURIDAD: el núcleo habilitó los puertos del BAR, los únicos que se tocan.
        unsafe { asm!("in eax, dx", out("eax") v, in("dx") self.base.wrapping_add(r), options(nostack, preserves_flags)) };
        v
    }

    fn escribir32(&self, r: u16, v: u32) {
        // SEGURIDAD: como en `leer32`.
        unsafe { asm!("out dx, eax", in("dx") self.base.wrapping_add(r), in("eax") v, options(nostack, preserves_flags)) };
    }

    fn sacar(&self, desde: usize, hasta: usize, bufer: &mut [u8]) {
        let trozo = &mut bufer[desde..hasta];
        // SEGURIDAD: puerto del BAR; escribe exactamente `trozo.len()` bytes en `trozo`.
        unsafe {
            asm!("rep insb", in("dx") self.base.wrapping_add(ENTRADA), inout("rdi") trozo.as_mut_ptr() => _,
                inout("rcx") trozo.len() => _, options(nostack, preserves_flags));
        }
    }

    /// Manda un datagrama ya armado; devuelve el resultado del hipervisor.
    fn mandar_crudo(&self, datos: &[u8]) -> i32 {
        // SEGURIDAD: puerto del BAR; solo lee `datos`.
        unsafe {
            asm!("rep outsb", in("dx") self.base.wrapping_add(SALIDA), inout("rsi") datos.as_ptr() => _,
                inout("rcx") datos.len() => _, options(nostack, preserves_flags, readonly));
        }
        self.leer32(RESULTADO) as i32
    }

    pub fn mandar(&self, destino: (u32, u32), origen: (u32, u32), carga: &[u8]) -> Result<u32, Fallo> {
        let mut d = Vec::with_capacity(CABECERA + carga.len());
        for v in [destino.0, destino.1, origen.0, origen.1] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&(carga.len() as u64).to_le_bytes());
        d.extend_from_slice(carga);
        let r = self.mandar_crudo(&d);
        u32::try_from(r).map_err(|_| Fallo::protocolo(&format!("VMCI rechazó un datagrama: {}", r)))
    }

    pub fn hiperllamada(&self, recurso: u32, carga: &[u8]) -> Result<u32, Fallo> {
        self.mandar((HIPERVISOR, recurso), ANONIMO, carga)
    }

    /// Reinicia, negocia los rasgos y habilita las interrupciones; devuelve el
    /// número de contexto propio.
    pub fn arrancar(&mut self) -> Result<u32, Fallo> {
        self.escribir32(CONTROL, CONTROL_REINICIAR);
        let rasgos = self.leer32(RASGOS);
        if rasgos == u32::MAX || rasgos & CON_DATAGRAMAS == 0 {
            return Err(Fallo::protocolo(&format!("VMCI sin datagramas (rasgos {:#x})", rasgos)));
        }
        self.paginas_64 = rasgos & CON_PAGINAS_64 != 0;
        self.escribir32(RASGOS, CON_DATAGRAMAS | if self.paginas_64 { CON_PAGINAS_64 } else { 0 });
        // Un recurso: que exista la hiperllamada del número de contexto.
        let mut consulta = [0u8; 12];
        consulta[..4].copy_from_slice(&1u32.to_le_bytes());
        consulta[8..].copy_from_slice(&PEDIR_CID.to_le_bytes());
        if self.hiperllamada(CONSULTAR_RECURSOS, &consulta)? != 1 {
            return Err(Fallo::no_soportado("el hipervisor no da el número de contexto de VMCI"));
        }
        let cid = self.hiperllamada(PEDIR_CID, &[])?;
        self.escribir32(MASCARA, CAUSA_DATAGRAMA);
        self.escribir32(CONTROL, CONTROL_HABILITAR);
        Ok(cid)
    }

    pub fn parar(&mut self) {
        self.escribir32(CONTROL, CONTROL_REINICIAR);
    }

    /// Lee y acusa la causa de la interrupción.
    pub fn causa(&self) -> u32 {
        match self.leer32(CAUSA) {
            u32::MAX => 0,
            c => c,
        }
    }

    /// Los datagramas que esperan.
    pub fn recoger(&mut self) -> Result<Vec<Datagrama>, Fallo> {
        let mut bufer = core::mem::take(&mut self.bufer);
        let r = self.recoger_en(&mut bufer);
        self.bufer = bufer;
        r
    }

    /// Los datagramas empiezan en cualquier límite de página del flujo; un
    /// destino inválido dice que no hay más.
    fn recoger_en(&self, bufer: &mut [u8]) -> Result<Vec<Datagrama>, Fallo> {
        let mut salida = Vec::new();
        let mut leidos = PAGINA;
        let mut en = 0;
        self.sacar(0, leidos, bufer);
        while salida.len() < MAX_DATAGRAMAS {
            let u32_en = |b: &[u8], d: usize| u32::from_le_bytes([b[d], b[d + 1], b[d + 2], b[d + 3]]);
            if leidos - en < CABECERA {
                break;
            }
            let destino = (u32_en(bufer, en), u32_en(bufer, en + 4));
            if destino.1 == INVALIDO {
                en = (en / PAGINA + 1) * PAGINA;
                if en >= leidos {
                    break;
                }
                continue;
            }
            let origen = (u32_en(bufer, en + 8), u32_en(bufer, en + 12));
            let largo = u64::from(u32_en(bufer, en + 16)) | u64::from(u32_en(bufer, en + 20)) << 32;
            if largo > (MAXIMO - CABECERA) as u64 {
                return Err(Fallo::protocolo(&format!("VMCI dio un datagrama de {} bytes", largo)));
            }
            let total = (CABECERA + largo as usize + 7) & !7;
            if total > leidos - en {
                // Se corre al principio y se lee el resto.
                bufer.copy_within(en..leidos, 0);
                let quedan = leidos - en;
                leidos = MAXIMO;
                en = 0;
                self.sacar(quedan, leidos, bufer);
            }
            let carga = bufer[en + CABECERA..en + CABECERA + largo as usize].to_vec();
            salida.push(Datagrama { origen, destino, carga });
            en += total;
            if leidos - en < CABECERA {
                en = 0;
                self.sacar(0, leidos, bufer);
            }
        }
        Ok(salida)
    }
}
