//! Envío, recepción, avisos del firmware y timbres.

use alloc::vec::Vec;

use controlador::familias::red::{Envio, ErrorTx, Novedades, Trama};
use controlador::pci::dma;

use crate::anillos::{Completados, DESCRIPTORES, COMPLETADOS, Pedido, TANDA};
use crate::bnxt::{Bnxt, Fase};
use crate::regs::*;

/// Lo más que parte el chip: 28 búferes de 2 KiB.
pub const MAX_SEGMENTAR: u32 = 0xe000;
const MINIMA: usize = 52;

impl Bnxt {
    /// Timbre de la fase 4: un registro de 32 bits por vector.
    fn timbre4(&self, i: usize, valor: u32) {
        let d = i * DB4_PASO;
        if d + 4 <= self.timbres.largo() {
            self.timbres.escribir32(d, valor);
        }
    }

    /// Timbre de las fases 5 y 7: la clase, el anillo y el índice.
    fn timbre5(&self, clase: u64, id: u16, indice: u32, tamano: u32) {
        let mut v = DB_L2 | clase | u64::from(id) << 32 | u64::from(indice & (tamano - 1));
        if self.fase == Fase::P7 {
            // La época cambia cada vuelta del anillo (bit 24).
            v |= DB_VALIDO | u64::from(indice & tamano != 0) << 24;
        }
        if self.base_timbres + 8 <= self.timbres.largo() {
            self.timbres.escribir64(self.base_timbres, v);
        }
    }

    fn timbre_envio(&self, i: usize) {
        let Some(c) = self.colas.get(i) else { return };
        dma::publicar();
        if self.fase == Fase::P4 {
            self.timbre4(i, DB4_TX | c.envios.productor % DESCRIPTORES);
        } else {
            self.timbre5(DB_SQ, c.envios.id, c.envios.productor, DESCRIPTORES);
        }
    }

    fn timbre_recepcion(&self, i: usize) {
        let Some(c) = self.colas.get(i) else { return };
        dma::publicar();
        if self.fase == Fase::P4 {
            self.timbre4(i, DB4_RX | c.recepcion.productor % DESCRIPTORES);
        } else {
            self.timbre5(DB_SRQ, c.recepcion.id, c.recepcion.productor, DESCRIPTORES);
        }
    }

    /// Entrega lo leído y vuelve a pedir aviso.
    fn rearmar(&self, i: usize) {
        let Some(c) = self.colas.get(i) else { return };
        dma::publicar();
        match &c.cq {
            None => self.timbre4(i, DB4_CP | DB4_INDICE | c.principal.leidos % COMPLETADOS),
            Some(cq) => {
                for (k, q) in cq.iter().enumerate() {
                    let marca = u64::from(c.marca[k]) << 25;
                    self.timbre5(DB_CQ_ARMAR | marca, q.id, q.leidos, COMPLETADOS);
                }
                self.timbre5(DB_NQ_ARMAR, c.principal.id, c.principal.leidos, COMPLETADOS);
            }
        }
    }

    pub fn cebar(&self, i: usize) {
        self.timbre_recepcion(i);
        self.rearmar(i);
    }

    pub fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendido || self.colas.is_empty() {
            return Err(ErrorTx::Suspendido);
        }
        let largo = envio.datos.len();
        let maximo = match envio.segmentar {
            Some(_) => MAX_SEGMENTAR as usize,
            None => usize::from(self.mtu) + 18,
        };
        if largo < 14 || largo > maximo {
            return Err(ErrorTx::Medida);
        }
        let mut pedido = Pedido::default();
        if let Some(s) = envio.suma {
            if s.protocolo != 6 && s.protocolo != 17 {
                return Err(ErrorTx::NoSoportado);
            }
            pedido.lflags = TX_SUMA_L4 | TX_SUMA_IP;
        }
        if let Some(mss) = envio.segmentar {
            // Las cabeceras van en mitades de 2 bytes.
            let cabeceras = envio
                .suma
                .and_then(|s| comun_broadcom::Tcp::leer(envio.datos, &s))
                .map(|t| comun_broadcom::Tcp::ETHERNET + t.cabeceras())
                .filter(|c| *c <= 510 && *c < largo);
            let Some(cabeceras) = cabeceras else { return Err(ErrorTx::NoSoportado) };
            if mss == 0 {
                return Err(ErrorTx::NoSoportado);
            }
            pedido.lflags |= TX_LSO | TX_T_IPID | (cabeceras as u32 / 2) << 16;
            pedido.mss = u32::from(mss);
        }
        if let Some(v) = envio.vlan {
            pedido.meta = TX_META_VLAN | TX_META_8021Q | u32::from(v);
        }
        let i = usize::from(envio.cola) % self.colas.len();
        let Some(c) = self.colas.get_mut(i) else { return Err(ErrorTx::Suspendido) };
        // El chip no rellena: por debajo de 52 bytes hay que hacerlo aquí.
        let mut relleno = [0u8; MINIMA];
        let datos = if largo < MINIMA {
            relleno[..largo].copy_from_slice(envio.datos);
            &relleno[..]
        } else {
            envio.datos
        };
        if !c.envios.poner(datos, pedido) {
            return Err(ErrorTx::ColaLlena);
        }
        self.timbre_envio(i);
        Ok(())
    }

    fn aviso(&mut self, e: [u32; 4]) {
        match (e[0] >> 16) as u16 {
            EV_ENLACE | EV_VELOCIDAD | EV_VELOCIDAD_CFG | EV_PHY_CFG => self.enlace_cambio = true,
            EV_REINICIO => {
                self.diario.avisar("el firmware avisa que se reinicia: se vuelve a tomar la función");
                self.reinicio_pedido = true;
            }
            _ => {}
        }
    }

    /// Lo que haya en un anillo de completado, hasta `TANDA` tramas.
    fn completados(&mut self, i: usize, cual: Option<usize>, tramas: &mut Vec<Trama>) -> bool {
        let mut hubo_rx = false;
        for _ in 0..COMPLETADOS {
            if tramas.len() >= TANDA {
                break;
            }
            let Some(c) = self.colas.get_mut(i) else { break };
            let anillo: &mut Completados = match (cual, &mut c.cq) {
                (Some(k), Some(cq)) => match cq.get_mut(k) {
                    Some(q) => q,
                    None => break,
                },
                _ => &mut c.principal,
            };
            let Some(e) = anillo.entrada(0) else { break };
            match e[0] & 0x3f {
                CMP_TX => {
                    anillo.avanzar(1);
                    if e[0] & (1 << 6) != 0 {
                        self.errores_tx = self.errores_tx.wrapping_add(1);
                    }
                    c.envios.liberar(e[1]);
                }
                CMP_TX_JUNTO => {
                    anillo.avanzar(1);
                    let salto = (e[3] & 0xff_ffff).wrapping_sub(c.envios.consumidor) % DESCRIPTORES;
                    c.envios.liberar(c.envios.consumidor.wrapping_add(salto));
                }
                CMP_RX | CMP_RX_V3 => {
                    // Son dos entradas; la segunda puede no estar todavía.
                    let Some(extension) = anillo.entrada(1) else { break };
                    anillo.avanzar(2);
                    match c.recepcion.recoger(e, extension, i as u16) {
                        Some(t) => tramas.push(t),
                        None => self.errores_rx = self.errores_rx.wrapping_add(1),
                    }
                    hubo_rx = true;
                }
                CMP_AVISO => {
                    anillo.avanzar(1);
                    self.aviso(e);
                }
                _ => anillo.avanzar(1),
            }
        }
        hubo_rx
    }

    pub fn atender(&mut self, numero: u32) -> Novedades {
        let mut novedades = Novedades::default();
        let i = numero as usize;
        if self.ausente || self.suspendido || i >= self.colas.len() {
            return novedades;
        }
        self.interrupciones = self.interrupciones.wrapping_add(1);
        let mut hubo_rx = false;
        if self.fase == Fase::P4 {
            hubo_rx = self.completados(i, None, &mut novedades.tramas);
        } else {
            for _ in 0..COMPLETADOS {
                let Some(c) = self.colas.get_mut(i) else { break };
                let Some(e) = c.principal.entrada(0) else { break };
                c.principal.avanzar(1);
                match e[0] & 0x3f {
                    NQ_CQ => {
                        // La clase va en el byte alto del identificador.
                        let k = ((e[1] >> 24) & 1) as usize;
                        c.marca[k] = (e[0] >> 6) & 3;
                    }
                    CMP_AVISO => self.aviso(e),
                    _ => {}
                }
            }
            hubo_rx |= self.completados(i, Some(0), &mut novedades.tramas);
            self.completados(i, Some(1), &mut novedades.tramas);
        }
        if hubo_rx {
            self.timbre_recepcion(i);
        }
        // Rearmar con entradas pendientes vuelve a avisar.
        self.rearmar(i);
        if let Some(v) = &self.vectores
            && let Err(f) = v.confirmar(numero)
        {
            self.diario.avisar(alloc::format!("al rearmar la interrupción: {}", f));
        }
        if core::mem::take(&mut self.enlace_cambio) {
            novedades.enlace = self.revisar_puerto();
        }
        novedades
    }
}
