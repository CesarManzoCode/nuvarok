//! Las órdenes al firmware de la serie 800, sobre la cola de administración.
//! Códigos y formatos cotejados con los encabezados de datos de Intel (I-077).

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::{Dma, Registros};
use controlador::{Causa, Fallo, espera};
use intel_ethernet::adminq::{AQ_RD, ColaAdmin, Orden, RegistrosAq};

use crate::ddp::{BUFER_DDP, Paso};

pub const AVISO_ENLACE: u16 = 0x0607;
/// Lo que ocupan las capacidades del PHY: 48 bytes y 16 módulos de 32.
pub const BYTES_PHY: usize = 560;
/// El objeto ya estaba.
const YA_EXISTE: u16 = 13;

const REGISTROS: RegistrosAq = RegistrosAq {
    atq_bajo: 0x80000,
    atq_alto: 0x80100,
    atq_largo: 0x80200,
    atq_cabeza: 0x80300,
    atq_cola: 0x80400,
    arq_bajo: 0x80080,
    arq_alto: 0x80180,
    arq_largo: 0x80280,
    arq_cabeza: 0x80380,
    arq_cola: 0x80480,
};

pub fn u16_de(b: &[u8], d: usize) -> u16 {
    b.get(d..d + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
}

pub fn u32_de(b: &[u8], d: usize) -> u32 {
    b.get(d..d + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Recursos {
    pub vectores: u32,
    pub trama_maxima: u32,
    /// Entradas de la tabla de reparto de la función.
    pub tabla_de_reparto: u32,
}

/// El puerto físico y su conmutador.
#[derive(Clone, Copy, Debug, Default)]
pub struct Puerto {
    pub lport: u8,
    pub conmutador: u16,
}

/// El enlace según el firmware.
#[derive(Clone, Copy, Debug, Default)]
pub struct Enlace {
    pub arriba: bool,
    pub velocidad: u16,
    pub modulo: bool,
}

pub fn leer_enlace(b: &[u8]) -> Enlace {
    let info = b.get(2).copied().unwrap_or(0);
    Enlace { arriba: info & 0x01 != 0, velocidad: u16_de(b, 10), modulo: info & 0x40 != 0 }
}

pub struct Admin {
    cola: ColaAdmin,
}

impl Admin {
    pub fn nueva(dma: &Dma) -> Result<Admin, Fallo> {
        Ok(Admin { cola: ColaAdmin::nueva(dma, REGISTROS)? })
    }

    pub fn encender(&mut self, r: &Registros) -> Result<(), Fallo> {
        self.cola.encender(r)
    }

    pub fn apagar(&mut self, r: &Registros) {
        if self.cola.encendida() {
            let _ = self.cola.mandar(r, Orden::nueva(0x0003).con([1, 0, 0, 0]), None);
            self.cola.apagar(r);
        }
    }

    fn orden(&mut self, r: &Registros, codigo: u16, p: [u32; 4]) -> Result<Orden, Fallo> {
        self.cola.mandar(r, Orden::nueva(codigo).con(p), None)
    }

    /// Una orden cuyo búfer lee el firmware.
    fn dar(&mut self, r: &Registros, codigo: u16, p: [u32; 4], datos: &mut [u8]) -> Result<Orden, Fallo> {
        let mut o = Orden::nueva(codigo).con(p);
        o.banderas |= AQ_RD;
        self.cola.mandar(r, o, Some(datos))
    }

    fn pedir(&mut self, r: &Registros, codigo: u16, p: [u32; 4], datos: &mut [u8]) -> Result<Orden, Fallo> {
        self.cola.mandar(r, Orden::nueva(codigo).con(p), Some(datos))
    }

    pub fn evento(&mut self, r: &Registros) -> Option<(u16, Vec<u8>)> {
        self.cola.evento(r).map(|e| (e.orden.codigo, e.datos))
    }

    /// Versión del firmware y de su interfaz.
    pub fn version(&mut self, r: &Registros) -> Result<[u32; 4], Fallo> {
        Ok(self.orden(r, 0x0001, [0; 4])?.parametros)
    }

    pub fn salir_de_pxe(&mut self, r: &Registros) {
        // Que ya estuviera fuera no es un fallo.
        let _ = self.orden(r, 0x0110, [2, 0, 0, 0]);
    }

    pub fn recursos(&mut self, r: &Registros) -> Result<Recursos, Fallo> {
        let mut b = alloc::vec![0u8; 4096];
        let o = self.pedir(r, 0x000a, [0; 4], &mut b)?;
        let cuantos = (o.parametros[1] as usize).min(b.len() / 32);
        let mut c = Recursos::default();
        for e in b.chunks_exact(32).take(cuantos) {
            match u16_de(e, 0) {
                0x40 => c.tabla_de_reparto = u32_de(e, 4),
                0x43 => c.vectores = u32_de(e, 4),
                0x47 => c.trama_maxima = u32_de(e, 4),
                _ => {}
            }
        }
        Ok(c)
    }

    pub fn mac(&mut self, r: &Registros) -> Result<[u8; 6], Fallo> {
        let mut b = [0u8; 32];
        let o = self.pedir(r, 0x0107, [0; 4], &mut b)?;
        let cuantas = ((o.parametros[1] & 0xff) as usize).clamp(1, 4);
        // Cada una: puerto, tipo (0 la de la red) y seis bytes.
        b.chunks_exact(8)
            .take(cuantas)
            .find(|e| e[1] == 0)
            .map(|e| [e[2], e[3], e[4], e[5], e[6], e[7]])
            .ok_or_else(|| Fallo::protocolo("el firmware no tiene la dirección de esta función"))
    }

    pub fn puerto(&mut self, r: &Registros) -> Result<Puerto, Fallo> {
        let mut b = alloc::vec![0u8; 2048];
        let o = self.pedir(r, 0x0200, [0; 4], &mut b)?;
        let cuantos = ((o.parametros[1] & 0xffff) as usize).min(b.len() / 6);
        b.chunks_exact(6)
            .take(cuantos)
            .find(|e| u16_de(e, 0) >> 14 == 0)
            .map(|e| Puerto { lport: u16_de(e, 0) as u8, conmutador: u16_de(e, 2) })
            .ok_or_else(|| Fallo::protocolo("el conmutador no tiene un puerto físico"))
    }

    /// Carga el paquete DDP. `false` si otro puerto del chip ya lo había hecho.
    pub fn cargar(&mut self, r: &Registros, pasos: &[Paso<'_>]) -> Result<bool, Fallo> {
        // El cerrojo de configuración global, para escribir, 3 s.
        let mut estado = 1u16;
        for _ in 0..300 {
            let (o, _) = self.cola.mandar_crudo(r, Orden::nueva(0x0008).con([4 | 2 << 16, 3000, 0, 0]), None)?;
            estado = o.parametros[3] as u16;
            if estado != 1 {
                break;
            }
            espera::pausa_ms(10);
        }
        match estado {
            0 => {}
            2 => return Ok(false),
            _ => return Err(Fallo::plazo("el cerrojo de configuración global del chip")),
        }
        let hecho = self.cargar_bufers(r, pasos);
        let _ = self.orden(r, 0x0009, [4, 0, 0, 0]);
        hecho
    }

    fn cargar_bufers(&mut self, r: &Registros, pasos: &[Paso<'_>]) -> Result<bool, Fallo> {
        let mut b = alloc::vec![0u8; BUFER_DDP];
        for (i, paso) in pasos.iter().enumerate() {
            b.copy_from_slice(paso.bufer);
            let mut o = Orden::nueva(0x0c40).con([u32::from(paso.ultimo), 0, 0, 0]);
            o.banderas |= AQ_RD;
            let (_, resultado) = self.cola.mandar_crudo(r, o, Some(&mut b))?;
            match resultado {
                0 => {}
                YA_EXISTE => return Ok(false),
                c => {
                    return Err(Fallo::nuevo(
                        Causa::Rechazado,
                        format!("el firmware rechazó el búfer {i} del paquete DDP con el código {c}"),
                    ));
                }
            }
        }
        Ok(true)
    }

    /// Crea la interfaz virtual (VSI) con una cola de recepción y devuelve su
    /// número. `datos` son sus 128 bytes de propiedades.
    pub fn crear_vsi(&mut self, r: &Registros, datos: &mut [u8; 128]) -> Result<u16, Fallo> {
        // Del fondo común, de tipo función física.
        let o = self.dar(r, 0x0210, [0, 2 << 16, 0, 0], datos)?;
        Ok(o.parametros[0] as u16 & 0x3ff)
    }

    pub fn cambiar_vsi(&mut self, r: &Registros, vsi: u16, datos: &mut [u8; 128]) -> Result<(), Fallo> {
        self.dar(r, 0x0211, [u32::from(vsi | 0x8000), 2 << 16, 0, 0], datos)?;
        Ok(())
    }

    /// El nodo del planificador de envío del que cuelgan las colas: se añade
    /// una rama desde el punto de entrada del conmutador hasta la capa de
    /// grupos de colas, que es la penúltima.
    pub fn rama_de_envio(&mut self, r: &Registros, lport: u8) -> Result<u32, Fallo> {
        let mut b = alloc::vec![0u8; 4096];
        self.pedir(r, 0x0412, [0; 4], &mut b)?;
        let capas = usize::from(u16_de(&b, 2));
        if !(3..=9).contains(&capas) {
            return Err(Fallo::protocolo(format!("un planificador de envío de {capas} capas")));
        }
        b.fill(0);
        self.pedir(r, 0x0400, [u32::from(lport), 0, 0, 0], &mut b)?;
        // Cabecera de 8 bytes y un elemento de 24 por capa: padre, nodo, tipo.
        let cuantos = usize::from(u16_de(&b, 4)).min(9);
        let nodos: Vec<(u32, u8)> = (0..cuantos).map(|i| (u32_de(&b, 12 + i * 24), b[16 + i * 24])).collect();
        let (mut capa, mut padre) = nodos
            .iter()
            .enumerate()
            .find(|(_, n)| n.1 == 2)
            .map(|(i, n)| (i, n.0))
            .ok_or_else(|| Fallo::protocolo("el planificador no tiene clase de tráfico"))?;
        // Los nodos que el firmware puso por defecto desde la capa del punto de
        // entrada (tipo 4) se quitan, del más hondo al más alto; las hojas
        // (tipo 5) no se pueden quitar solas y caen con su padre.
        if let Some(entrada) = nodos.iter().rposition(|n| n.1 == 4) {
            for i in (entrada.max(1)..nodos.len()).rev() {
                if nodos[i].1 == 5 {
                    let _ = self.quitar_nodo(r, nodos[i - 1].0, nodos[i].0);
                } else {
                    self.quitar_nodo(r, nodos[i - 1].0, nodos[i].0)
                        .map_err(|f| f.en("al quitar el árbol de envío por defecto"))?;
                }
            }
        }
        let grupos = capas - 2;
        if capa >= grupos {
            return Err(Fallo::protocolo(format!("la clase de tráfico está en la capa {capa} de {capas}")));
        }
        while capa < grupos {
            let mut e = [0u8; 32];
            e[0..4].copy_from_slice(&padre.to_le_bytes());
            e[4..6].copy_from_slice(&1u16.to_le_bytes());
            e[8..12].copy_from_slice(&padre.to_le_bytes());
            // Elemento genérico con sus dos anchos de banda, sin límite.
            e[16] = 3;
            e[17] = 0x07;
            e[22..24].copy_from_slice(&4u16.to_le_bytes());
            e[26..28].copy_from_slice(&4u16.to_le_bytes());
            self.dar(r, 0x0401, [1, 0, 0, 0], &mut e)?;
            padre = u32_de(&e, 12);
            capa += 1;
        }
        Ok(padre)
    }

    /// Pide al firmware un recurso libre del tipo (con banderas) `tipo`.
    pub fn pedir_recurso(&mut self, r: &Registros, tipo: u16) -> Result<u16, Fallo> {
        let mut b = [0u8; 6];
        b[0..2].copy_from_slice(&tipo.to_le_bytes());
        b[2] = 1;
        self.dar(r, 0x0208, [1, 0, 0, 0], &mut b)?;
        Ok(u16_de(&b, 4))
    }

    pub fn soltar_recurso(&mut self, r: &Registros, tipo: u16, cual: u16) -> Result<(), Fallo> {
        let mut b = [0u8; 6];
        b[0..2].copy_from_slice(&tipo.to_le_bytes());
        b[2] = 1;
        b[4..6].copy_from_slice(&cual.to_le_bytes());
        self.dar(r, 0x0209, [1, 0, 0, 0], &mut b)?;
        Ok(())
    }

    /// Cambia tablas del paquete ya cargado, con el cerrojo de cambios.
    pub fn actualizar_paquete(&mut self, r: &Registros, bufer: &mut [u8]) -> Result<(), Fallo> {
        let mut libre = false;
        for _ in 0..100 {
            // El cerrojo de cambios, para escribir, 1 s.
            let (_, resultado) = self.cola.mandar_crudo(r, Orden::nueva(0x0008).con([3 | 2 << 16, 1000, 0, 0]), None)?;
            if resultado == 0 {
                libre = true;
                break;
            }
            espera::pausa_ms(10);
        }
        if !libre {
            return Err(Fallo::plazo("el cerrojo de cambios del paquete"));
        }
        // Último búfer; se manda hasta el fin que declara.
        let fin = usize::from(u16_de(bufer, 2)).min(bufer.len());
        let hecho = self.dar(r, 0x0c42, [1, 0, 0, 0], &mut bufer[..fin]).map(|_| ());
        let _ = self.orden(r, 0x0009, [3, 0, 0, 0]);
        hecho
    }

    /// La clave Toeplitz y la tabla de colas de la función.
    pub fn repartir(&mut self, r: &Registros, vsi: u16, colas: u16, entradas: u32) -> Result<(), Fallo> {
        let cual = u32::from(vsi | 0x8000);
        // 40 bytes de clave y 12 de extensión.
        let mut clave = [0u8; 52];
        for (i, b) in clave.iter_mut().enumerate() {
            *b = if i % 2 == 0 { 0x6d } else { 0x5a };
        }
        self.dar(r, 0x0b02, [cual, 0, 0, 0], &mut clave)?;
        let (entradas, codigo) = match entradas {
            2048 => (2048usize, 2u32),
            512 => (512, 1),
            _ => (128, 0),
        };
        let mut tabla: Vec<u8> = (0..entradas).map(|i| (i % usize::from(colas.max(1))) as u8).collect();
        // Tabla de la función (tipo 1) y el código de su tamaño.
        self.dar(r, 0x0b03, [cual | (1 | codigo << 2) << 16, 0, 0, 0], &mut tabla)?;
        Ok(())
    }

    fn quitar_nodo(&mut self, r: &Registros, padre: u32, nodo: u32) -> Result<(), Fallo> {
        // Cabecera (padre y cuántos) y el identificador del nodo; un grupo.
        let mut b = [0u8; 12];
        b[0..4].copy_from_slice(&padre.to_le_bytes());
        b[4] = 1;
        b[8..12].copy_from_slice(&nodo.to_le_bytes());
        self.dar(r, 0x040f, [1, 0, 0, 0], &mut b)?;
        Ok(())
    }

    /// Añade una cola de envío bajo `padre`, con su contexto de 22 bytes.
    pub fn anadir_cola_tx(&mut self, r: &Registros, padre: u32, cola: u16, contexto: &[u8; 22]) -> Result<(), Fallo> {
        let mut b = [0u8; 56];
        b[0..4].copy_from_slice(&padre.to_le_bytes());
        b[4] = 1;
        b[8..10].copy_from_slice(&cola.to_le_bytes());
        b[16..38].copy_from_slice(contexto);
        // Planificación: elemento hoja con los anchos por defecto.
        b[41] = 0x07;
        b[46..48].copy_from_slice(&4u16.to_le_bytes());
        b[50..52].copy_from_slice(&4u16.to_le_bytes());
        self.dar(r, 0x0c30, [1, 0, 0, 0], &mut b)?;
        Ok(())
    }

    pub fn quitar_cola_tx(&mut self, r: &Registros, padre: u32, cola: u16) -> Result<(), Fallo> {
        let mut b = [0u8; 8];
        b[0..4].copy_from_slice(&padre.to_le_bytes());
        b[4] = 1;
        b[6..8].copy_from_slice(&cola.to_le_bytes());
        // Una entrada.
        self.dar(r, 0x0c31, [1 << 8, 0, 0, 0], &mut b)?;
        Ok(())
    }

    /// Añade una regla del conmutador y devuelve su índice.
    pub fn poner_regla(&mut self, r: &Registros, regla: &mut [u8; 32]) -> Result<u16, Fallo> {
        self.dar(r, 0x02a0, [1, 0, 0, 0], regla)?;
        Ok(u16_de(regla, 12))
    }

    pub fn quitar_regla(&mut self, r: &Registros, indice: u16) -> Result<(), Fallo> {
        let mut b = [0u8; 16];
        b[12..14].copy_from_slice(&indice.to_le_bytes());
        self.dar(r, 0x02a2, [1, 0, 0, 0], &mut b)?;
        Ok(())
    }

    /// La trama más larga, con el tiempo de pausa que se envía y el umbral
    /// para repetirla (los que el chip ya tiene).
    pub fn trama_maxima(&mut self, r: &Registros, bytes: u16, pausa: u16, umbral: u16) -> Result<(), Fallo> {
        self.orden(r, 0x0603, [u32::from(bytes), u32::from(pausa) | u32::from(umbral) << 16, 0, 0])?;
        Ok(())
    }

    /// Pone el puerto en el modo de una sola VLAN, que es el que se programa
    /// aquí. `false` si el firmware no tiene modos de VLAN.
    pub fn vlan_sencilla(&mut self, r: &Registros) -> Result<bool, Fallo> {
        let mut modo = [0u8; 100];
        if self.pedir(r, 0x020d, [0; 4], &mut modo).is_err() {
            return Ok(false);
        }
        // Parámetros del puerto: modo de bucle válido y normal, sin doble VLAN.
        self.orden(r, 0x0203, [0, 0x04 << 16, 0, 0])?;
        // Etiqueta de prioridad en la VLAN interior, paquetes RDMA de modo
        // sencillo y protocolo de gestión el interior.
        let mut b = [0u8; 100];
        b[1] = 0x4;
        b[66] = 0x10;
        b[69] = 0x11;
        self.dar(r, 0x020c, [0; 4], &mut b)?;
        Ok(true)
    }

    /// Lo que admite el PHY con lo que tiene puesto (cable o módulo).
    pub fn capacidades_phy(&mut self, r: &Registros, lport: u8) -> Result<[u8; BYTES_PHY], Fallo> {
        let mut b = [0u8; BYTES_PHY];
        // Informe de la topología con su medio.
        self.pedir(r, 0x0600, [u32::from(lport) | 0x02 << 16, 0, 0, 0], &mut b)?;
        Ok(b)
    }

    pub fn configurar_phy(&mut self, r: &Registros, lport: u8, datos: &mut [u8; 24]) -> Result<(), Fallo> {
        self.dar(r, 0x0601, [u32::from(lport), 0, 0, 0], datos)?;
        Ok(())
    }

    /// La dirección con la que el firmware reconoce el paquete mágico.
    pub fn mac_de_despertar(&mut self, r: &Registros, mac: [u8; 6]) -> Result<(), Fallo> {
        // Banderas: cambiar la dirección local y la de despertar.
        let p0 = 0x40 << 8 | u32::from(mac[0]) << 16 | u32::from(mac[1]) << 24;
        self.orden(r, 0x0108, [p0, u32::from_le_bytes([mac[2], mac[3], mac[4], mac[5]]), 0, 0])?;
        Ok(())
    }

    /// Enciende el enlace, pide sus avisos y devuelve cómo está.
    pub fn enlace(&mut self, r: &Registros, lport: u8) -> Result<Enlace, Fallo> {
        let p = u32::from(lport);
        // La máscara calla lo que tiene a 1: se dejan enlace, módulo ausente y
        // módulo rechazado.
        let callar = !(0x0002u16 | 0x0004 | 0x0100);
        self.orden(r, 0x0613, [p, 0, u32::from(callar), 0])?;
        // Habilitar y volver a negociar.
        let _ = self.orden(r, 0x0605, [p | 0x06 << 16, 0, 0, 0]);
        let mut b = [0u8; 56];
        self.pedir(r, AVISO_ENLACE, [p | 0x3 << 16, 0, 0, 0], &mut b)?;
        Ok(leer_enlace(&b))
    }
}
