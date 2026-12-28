//! IPC con el firmware y los mensajes JSM que van por él. Cada mensaje del host
//! es una cabecera de 64 bytes y un JSM de 128 en memoria compartida; la
//! dirección de la cabecera se mete en la cola de la NPU. Lo que ella manda
//! llega igual por la suya.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;

use controlador::pci::dma::{self, Tramos};
use controlador::{Causa, Fallo, espera};

use crate::equipo::Equipo;

const CABECERA: usize = 64;
const MENSAJE: usize = 128;
const RANURA: usize = CABECERA + MENSAJE;
pub const AREA: usize = 16 * 1024;

const CANAL_ARRANQUE: u16 = 0x3ff;
const DATOS_ARRANQUE: u32 = 0x424f_4f54;
pub const CANAL_ASINCRONO: u16 = 0;
pub const CANAL_GENERAL: u16 = 10;
const CANAL_TRABAJOS: u16 = 11;

pub const RESET_MOTOR: u32 = 0x1100;
pub const DESREGISTRAR_TIMBRE: u32 = 0x1103;
pub const LATIDO: u32 = 0x1104;
pub const PONER_BANDAS: u32 = 0x1113;
pub const CREAR_COLA: u32 = 0x1114;
pub const DESTRUIR_COLA: u32 = 0x1115;
pub const PROPIEDADES: u32 = 0x1116;
pub const REGISTRAR_TIMBRE: u32 = 0x1117;
pub const REANUDAR_MOTOR: u32 = 0x111b;
pub const ENTRAR_D0I3: u32 = 0x1202;
const TRABAJO_HECHO: u32 = 0x2100;

/// El tipo de la respuesta que corresponde a cada pedido.
fn respuesta_de(pedido: u32) -> u32 {
    match pedido {
        RESET_MOTOR => 0x2200,
        DESREGISTRAR_TIMBRE => 0x2203,
        LATIDO => 0x2204,
        PONER_BANDAS => 0x2214,
        CREAR_COLA => 0x2215,
        DESTRUIR_COLA => 0x2216,
        PROPIEDADES => 0x2217,
        // La del registro con colas del hardware es la misma que la del simple.
        REGISTRAR_TIMBRE => 0x2202,
        REANUDAR_MOTOR => 0x221c,
        ENTRAR_D0I3 => 0x2302,
        _ => 0,
    }
}

/// La carga de un mensaje: 96 bytes.
#[derive(Clone, Copy)]
pub struct Carga(pub [u8; 96]);

impl Carga {
    pub fn nueva() -> Carga {
        Carga([0; 96])
    }

    pub fn u32(mut self, en: usize, v: u32) -> Carga {
        if let Some(d) = self.0.get_mut(en..en + 4) {
            d.copy_from_slice(&v.to_le_bytes());
        }
        self
    }

    pub fn u64(self, en: usize, v: u64) -> Carga {
        self.u32(en, v as u32).u32(en + 4, (v >> 32) as u32)
    }

    pub fn leer32(&self, en: usize) -> u32 {
        self.0.get(en..en + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn leer64(&self, en: usize) -> u64 {
        u64::from(self.leer32(en)) | u64::from(self.leer32(en + 4)) << 32
    }
}

/// Un trabajo que el firmware dio por terminado.
pub struct Terminado {
    pub trabajo: u32,
    pub estado: u32,
}

struct Entrante {
    canal: u16,
    tipo: u32,
    pedido: u32,
    resultado: u32,
    carga: Carga,
    /// Fue el aviso de que arrancó.
    arranque: bool,
}

pub struct Ipc {
    pub salida: Tramos,
    pub entrada: Tramos,
    /// Direcciones NPU de las dos áreas.
    pub salida_npu: u64,
    pub entrada_npu: u64,
    ranura: usize,
    siguiente: u32,
    pub terminados: VecDeque<Terminado>,
    /// Lo raro que se vio al leer.
    pub quejas: VecDeque<String>,
}

impl Ipc {
    pub fn nuevo(salida: Tramos, salida_npu: u64, entrada: Tramos, entrada_npu: u64) -> Ipc {
        let mut i = Ipc { salida, entrada, salida_npu, entrada_npu, ranura: 0, siguiente: 0, terminados: VecDeque::new(), quejas: VecDeque::new() };
        i.limpiar();
        i
    }

    /// Antes de un arranque en frío: nada de lo anterior vale.
    pub fn limpiar(&mut self) {
        for t in [&self.salida, &self.entrada] {
            t.poner_cero(0, t.largo());
            t.vaciar_cache(0, t.largo());
        }
        self.ranura = 0;
        self.terminados.clear();
    }

    fn quejarse(&mut self, t: String) {
        if self.quejas.len() >= 32 {
            self.quejas.pop_front();
        }
        self.quejas.push_back(t);
    }

    /// Saca un mensaje de la cola, si hay, y libera su memoria.
    fn sacar(&mut self, e: &Equipo) -> Result<Option<Entrante>, Fallo> {
        if e.ipc_pendientes() == 0 {
            return Ok(None);
        }
        let direccion = e.ipc_sacar();
        if direccion == u32::MAX {
            return Err(Fallo::ausente("la cola de IPC de la NPU"));
        }
        let desde = u64::from(direccion).wrapping_sub(self.entrada_npu);
        if desde % 4 != 0 || desde > (AREA - CABECERA) as u64 {
            return Err(Fallo::protocolo(format!("la NPU entregó un mensaje en {:#x}, fuera de su área", direccion)));
        }
        let en = desde as usize;
        self.entrada.vaciar_cache(en, CABECERA);
        dma::recoger();
        let datos = self.entrada.leer32(en);
        let canal = self.entrada.leer32(en + 8) as u16;
        let mut m = Entrante { canal, tipo: 0, pedido: 0, resultado: 0, carga: Carga::nueva(), arranque: false };
        if canal == CANAL_ARRANQUE {
            m.arranque = datos == DATOS_ARRANQUE;
        } else {
            let msj = u64::from(datos).wrapping_sub(self.entrada_npu);
            if msj % 8 != 0 || msj > (AREA - MENSAJE) as u64 {
                self.liberar(en, None);
                return Err(Fallo::protocolo(format!("el mensaje JSM en {:#x} cae fuera del área", datos)));
            }
            let msj = msj as usize;
            self.entrada.vaciar_cache(msj, MENSAJE);
            m.tipo = self.entrada.leer32(msj + 8);
            m.pedido = self.entrada.leer32(msj + 16);
            m.resultado = self.entrada.leer32(msj + 20);
            self.entrada.copiar_de(msj + 32, &mut m.carga.0);
            self.liberar(en, Some(msj));
            return Ok(Some(m));
        }
        self.liberar(en, None);
        Ok(Some(m))
    }

    /// Estado «libre» en la cabecera (byte 12) y en el mensaje (byte 12).
    fn liberar(&self, cabecera: usize, mensaje: Option<usize>) {
        self.entrada.escribir(cabecera + 12, 0u8);
        self.entrada.vaciar_cache(cabecera, CABECERA);
        if let Some(m) = mensaje {
            self.entrada.escribir(m + 12, 0u32);
            self.entrada.vaciar_cache(m, MENSAJE);
        }
    }

    fn repartir(&mut self, m: &Entrante) {
        if m.canal == CANAL_TRABAJOS && m.tipo == TRABAJO_HECHO {
            if m.resultado == 0 {
                self.terminados.push_back(Terminado { trabajo: m.carga.leer32(8), estado: m.carga.leer32(12) });
            } else {
                self.quejarse(format!("aviso de trabajo terminado con resultado {:#x}", m.resultado));
            }
        }
    }

    /// Vacía la cola de entrada: hasta que no quede nada, la NPU no vuelve a
    /// interrumpir.
    pub fn vaciar(&mut self, e: &Equipo) -> Result<(), Fallo> {
        for _ in 0..256 {
            match self.sacar(e)? {
                Some(m) => self.repartir(&m),
                None => return Ok(()),
            }
        }
        Err(Fallo::protocolo("la cola de IPC de la NPU no se vacía"))
    }

    /// Espera el aviso de que el firmware arrancó.
    pub fn esperar_arranque(&mut self, e: &Equipo, plazo_us: u64) -> Result<(), Fallo> {
        let mut fallo = None;
        let llego = espera::hasta(plazo_us, || match self.sacar(e) {
            Ok(Some(m)) if m.arranque => true,
            Ok(Some(m)) => {
                self.repartir(&m);
                false
            }
            Ok(None) => false,
            Err(f) => {
                fallo = Some(f);
                true
            }
        });
        match fallo {
            Some(f) => Err(f),
            None if llego => Ok(()),
            None => Err(Fallo::plazo("el arranque del firmware de la NPU")),
        }
    }

    /// Manda un mensaje JSM y espera su respuesta.
    pub fn pedir(&mut self, e: &Equipo, canal: u16, tipo: u32, carga: Carga, plazo_us: u64) -> Result<Carga, Fallo> {
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        let pedido = self.siguiente;
        let en = self.ranura * RANURA;
        self.ranura = (self.ranura + 1) % (AREA / RANURA);
        let cabecera = self.salida_npu + en as u64;
        let msj = en + CABECERA;
        self.salida.poner_cero(en, RANURA);
        self.salida.escribir(en, (self.salida_npu + msj as u64) as u32);
        self.salida.escribir(en + 4, MENSAJE as u32);
        // Canal, nodo de origen (host) y de destino (NPU), y ocupado.
        self.salida.escribir(en + 8, u32::from(canal) | 1 << 24);
        self.salida.escribir(en + 12, 1u8);
        self.salida.escribir(msj + 8, tipo);
        self.salida.escribir(msj + 12, 1u32);
        self.salida.escribir(msj + 16, pedido);
        self.salida.copiar_a(msj + 32, &carga.0);
        self.salida.vaciar_cache(en, RANURA);
        dma::publicar();
        e.ipc_enviar(cabecera as u32);

        let mut hallada: Option<Result<Entrante, Fallo>> = None;
        espera::hasta(plazo_us, || match self.sacar(e) {
            Ok(Some(m)) if m.canal == canal && m.pedido == pedido && !m.arranque => {
                hallada = Some(Ok(m));
                true
            }
            Ok(Some(m)) => {
                self.repartir(&m);
                false
            }
            Ok(None) => false,
            Err(f) => {
                hallada = Some(Err(f));
                true
            }
        });
        let m = hallada.ok_or_else(|| Fallo::plazo(&format!("la respuesta al mensaje {:#06x} del firmware", tipo)))??;
        if m.tipo != respuesta_de(tipo) || m.resultado != 0 {
            return Err(Fallo::nuevo(
                Causa::Rechazado,
                format!("el firmware contestó {:#06x} con resultado {:#x} al mensaje {:#06x}", m.tipo, m.resultado, tipo),
            ));
        }
        Ok(m.carga)
    }
}
