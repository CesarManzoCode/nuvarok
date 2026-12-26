//! El VNIC y sus filtros, el enlace, los contadores, los cuelgues y el sueño.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun_broadcom as comun;
use controlador::familias::red::{Contadores, Despertar, EstadoEnlace, Filtro, Negociar};
use controlador::pci::Capacidades as Pci;
use controlador::{Fallo};

use crate::anillos::Recepcion;
use crate::bnxt::{Bnxt, Fase, GRUPOS, MTU_GRANDE, OTRAS};
use crate::hwrm::Peticion;
use crate::regs::*;

/// Segundos sin avanzar un envío antes de dar la cola por trabada.
const TRABADA: u32 = 5;

impl Bnxt {
    /// Crea el VNIC, su reparto y sus filtros sobre las colas ya pedidas.
    pub fn armar_recepcion(&mut self) -> Result<(), Fallo> {
        let mut p = Peticion::nueva(VNIC_ALLOC, 24);
        p.u32(16, 1);
        let vnic = self.hwrm.enviar(p)?.u32(8) as u16;
        self.vnic = Some(vnic);
        let rss = self.hwrm.enviar(Peticion::nueva(RSS_CTX_ALLOC, 16))?.u16(8);
        self.rss = Some(rss);
        self.configurar_vnic()?;
        self.repartir(vnic, rss)?;
        let mut p = Peticion::nueva(VNIC_PLCMODES_CFG, 40);
        // Que una trama grande llegue entera a su búfer.
        let umbral = self.colas.first().map_or(0, |c| c.recepcion.largo) as u16;
        p.u32(16, 2).u32(20, 1).u32(24, u32::from(vnic)).u16(28, umbral);
        if let Err(f) = self.hwrm.enviar(p) {
            self.diario.avisar(format!("al pedir que las tramas no se partan: {}", f));
        }
        self.poner_filtros()
    }

    pub fn configurar_vnic(&mut self) -> Result<(), Fallo> {
        let Some(vnic) = self.vnic else { return Ok(()) };
        let Some(c) = self.colas.first() else { return Ok(()) };
        let mut p = Peticion::nueva(VNIC_CFG, 48);
        p.u32(16, if self.vlan.is_some() { 2 } else { 0 }).u16(24, vnic);
        p.u16(30, 0xffff).u16(32, 0xffff).u16(34, self.mtu.saturating_add(18));
        if self.fase == Fase::P4 {
            // Grupo por omisión, reparto y MRU.
            p.u32(20, 0x1 | 0x2 | 0x10).u16(26, c.grupo.unwrap_or(0xffff)).u16(28, self.rss.unwrap_or(0xffff));
        } else {
            let cq = c.cq.as_ref().map_or(0xffff, |q| q[0].id);
            p.u32(20, 0x20 | 0x40 | 0x10).u16(36, c.recepcion.id).u16(38, cq);
        }
        self.hwrm.enviar(p)?;
        Ok(())
    }

    /// Reparte la recepción entre las colas por las direcciones y puertos.
    fn repartir(&mut self, vnic: u16, rss: u16) -> Result<(), Fallo> {
        let n = self.colas.len();
        if n == 0 {
            return Ok(());
        }
        for i in 0..10 {
            let azar = comun::mac_al_azar();
            self.clave_rss.copiar_a(i * 4, &azar[2..6]);
        }
        let entradas = if self.fase == Fase::P4 { 128 } else { 64 };
        for k in 0..entradas {
            let Some(c) = self.colas.get(k % n) else { break };
            if self.fase == Fase::P4 {
                self.tabla_rss.escribir::<u16>(k * 2, c.grupo.unwrap_or(0xffff));
            } else {
                self.tabla_rss.escribir::<u16>(k * 4, c.recepcion.id);
                self.tabla_rss.escribir::<u16>(k * 4 + 2, c.cq.as_ref().map_or(0xffff, |q| q[0].id));
            }
        }
        let mut p = Peticion::nueva(VNIC_RSS_CFG, 48);
        // IPv4, TCP/IPv4, IPv6 y TCP/IPv6.
        p.u32(16, 0x1 | 0x2 | 0x8 | 0x10).u16(20, vnic).u8(23, 1);
        p.u64(24, self.tabla_rss.bus()).u64(32, self.clave_rss.bus()).u16(40, rss);
        self.hwrm.enviar(p)?;
        Ok(())
    }

    fn filtro_de(&mut self, mac: [u8; 6], vnic: u16) -> Result<u64, Fallo> {
        let mut p = Peticion::nueva(L2_FILTER_ALLOC, 96);
        // Recepción, cabecera de fuera; dirección, máscara y destino.
        p.u32(16, 0x1 | 0x8).u32(20, 0x1 | 0x2 | 0x8000).bytes(24, &mac).bytes(32, &[0xff; 6]).u16(78, vnic);
        Ok(self.hwrm.enviar(p)?.u64(8))
    }

    fn soltar_filtros(&mut self) {
        while let Some(id) = self.filtros.pop() {
            let mut p = Peticion::nueva(L2_FILTER_FREE, 24);
            p.u64(16, id);
            self.soltar(p);
        }
    }

    /// Las direcciones propias y lo que además se acepta.
    pub fn poner_filtros(&mut self) -> Result<(), Fallo> {
        let Some(vnic) = self.vnic else { return Ok(()) };
        self.soltar_filtros();
        let propia = self.filtro_de(self.mac, vnic)?;
        self.filtros.push(propia);
        let otras = self.filtro.direcciones.clone();
        let mut sobran = otras.len() > OTRAS;
        for mac in otras.into_iter().take(OTRAS) {
            match self.filtro_de(mac, vnic) {
                Ok(id) => self.filtros.push(id),
                Err(f) => {
                    self.diario.avisar(format!("al añadir la dirección {}: {}", comun::texto_mac(&mac), f));
                    sobran = true;
                }
            }
        }
        // Difusión; grupos en tabla o todos; promiscuo.
        let mut mascara = 0x8u32;
        let grupos = self.filtro.grupos.len();
        let mut cuantos = 0;
        if self.filtro.todos_los_grupos || grupos > GRUPOS {
            mascara |= 0x4;
        } else if grupos > 0 {
            mascara |= 0x2;
            cuantos = grupos;
            for (i, g) in self.filtro.grupos.iter().enumerate() {
                self.tabla_grupos.copiar_a(i * 6, g);
            }
        }
        // Con más direcciones de las que caben solo queda aceptar todo.
        if self.filtro.promiscuo || sobran {
            mascara |= 0x10 | 0x100;
        }
        let mut p = Peticion::nueva(L2_SET_RX_MASK, 56);
        p.u32(16, u32::from(vnic)).u32(20, mascara).u64(24, self.tabla_grupos.bus()).u32(32, cuantos as u32);
        self.hwrm.enviar(p)?;
        Ok(())
    }

    pub fn desarmar_recepcion(&mut self) {
        self.soltar_filtros();
        if let Some(rss) = self.rss.take() {
            let mut p = Peticion::nueva(RSS_CTX_FREE, 24);
            p.u16(16, rss);
            self.soltar(p);
        }
        if let Some(vnic) = self.vnic.take() {
            let mut p = Peticion::nueva(VNIC_FREE, 24);
            p.u32(16, u32::from(vnic));
            self.soltar(p);
        }
    }

    pub fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        if !comun::mac_valida(&mac) {
            return Err(Fallo::no_soportado("una dirección de grupo o nula"));
        }
        if self.vf {
            let mut p = Peticion::nueva(FUNC_VF_CFG, 72);
            p.u32(16, 0x8).bytes(26, &mac);
            self.hwrm.enviar(p).map_err(|f| f.en("la función física no admite esa dirección"))?;
        }
        let anterior = self.mac;
        self.mac = mac;
        if let Err(f) = self.poner_filtros() {
            self.mac = anterior;
            let _ = self.poner_filtros();
            return Err(f);
        }
        Ok(())
    }

    pub fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = filtro.clone();
        self.poner_filtros()
    }

    pub fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.vlan = vlan.map(Vec::from);
        self.configurar_vnic()
    }

    pub fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if !(68..=MTU_GRANDE).contains(&mtu) {
            return Err(Fallo::no_soportado("ese MTU"));
        }
        if mtu == self.mtu {
            return Ok(());
        }
        // Se prueba que haya memoria antes de deshacer lo que anda.
        drop(Recepcion::nueva(&self.dma, mtu)?);
        let anterior = self.mtu;
        self.bajar();
        self.mtu = mtu;
        if let Err(f) = self.levantar() {
            self.diario.avisar(format!("con el MTU {}: {}", mtu, f));
            self.bajar();
            self.mtu = anterior;
            self.levantar()?;
            return Err(f);
        }
        Ok(())
    }

    /// Lee el puerto; `Some` si cambió.
    pub fn revisar_puerto(&mut self) -> Option<EstadoEnlace> {
        let antes = self.puerto.estado;
        match self.puerto.leer(&mut self.hwrm) {
            Ok(ahora) => (ahora != antes).then_some(ahora),
            Err(f) => {
                // Una función virtual puede no tener permiso: queda sin enlace.
                if antes.arriba {
                    self.diario.avisar(format!("al leer el enlace: {}", f));
                }
                None
            }
        }
    }

    pub fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        if self.vf {
            return Err(Fallo::no_soportado("elegir la velocidad desde una función virtual"));
        }
        self.puerto.negociar(&mut self.hwrm, como)
    }

    pub fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.ausente || self.suspendido {
            return None;
        }
        if matches!(self.aparato.config_leer(0, 2), Ok(0xffff) | Err(_)) {
            self.ausente = true;
            self.diario.avisar("el aparato ya no está");
            self.puerto.estado = EstadoEnlace::default();
            return Some(self.puerto.estado);
        }
        let mut trabada = false;
        for c in &mut self.colas {
            if c.envios.en_uso() != 0 && c.envios.consumidor == c.visto {
                c.quieta += 1;
                trabada |= c.quieta >= TRABADA;
            } else {
                c.quieta = 0;
            }
            c.visto = c.envios.consumidor;
        }
        if trabada {
            self.diario.avisar(format!("un envío lleva {} s sin avanzar", TRABADA));
        }
        if trabada || self.reinicio_pedido || self.hwrm.mudo {
            self.reiniciar();
        }
        self.revisar_puerto()
    }

    fn reiniciar(&mut self) {
        self.reinicios = self.reinicios.wrapping_add(1);
        self.reinicio_pedido = false;
        self.bajar();
        if let Err(f) = self.volver_a_tomar() {
            self.diario.avisar(format!("no se pudo reiniciar la función: {}", f));
            // Se vuelve a intentar en la próxima revisión.
            self.reinicio_pedido = true;
        }
    }

    pub fn guardar_contadores(&mut self) {
        for c in &self.colas {
            for (k, v) in self.anteriores.iter_mut().enumerate() {
                *v = v.wrapping_add(c.estadisticas.leer64(k * 8));
            }
        }
    }

    pub fn contadores(&self) -> Contadores {
        let mut t = self.anteriores;
        for c in &self.colas {
            for (k, v) in t.iter_mut().enumerate() {
                *v = v.wrapping_add(c.estadisticas.leer64(k * 8));
            }
        }
        let suma = |a: u64, b: u64, c: u64| a.wrapping_add(b).wrapping_add(c);
        Contadores {
            rx_tramas: suma(t[0], t[1], t[2]),
            rx_bytes: suma(t[5], t[6], t[7]),
            rx_errores: t[4].wrapping_add(self.errores_rx),
            rx_perdidas: t[3],
            tx_tramas: suma(t[8], t[9], t[10]),
            tx_bytes: suma(t[13], t[14], t[15]),
            tx_errores: suma(t[11], t[12], self.errores_tx),
            interrupciones: self.interrupciones,
            otros: alloc::vec![(String::from("reinicios"), self.reinicios)],
        }
    }

    pub fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        if que.enlace || que.magico && !self.puede_despertar() {
            return Err(Fallo::no_soportado("ese modo de despertar con esta tarjeta"));
        }
        self.despertar = que;
        Ok(())
    }

    pub fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.ausente || self.suspendido {
            return notas;
        }
        self.bajar();
        if self.despertar.magico {
            let mut p = Peticion::nueva(WOL_FILTER_ALLOC, 64);
            // Paquete mágico a la dirección propia.
            p.u32(20, 1).u16(24, self.puerto_id).bytes(32, &self.mac);
            match self.hwrm.enviar(p) {
                Ok(r) => {
                    self.filtro_wol = Some(r.u8(8));
                    notas.push(String::from("preparado para despertar con el paquete mágico"));
                }
                Err(f) => notas.push(format!("al preparar el despertar: {}", f)),
            }
        }
        self.desregistrar();
        self.suspendido = true;
        if let Err(e) = self.aparato.bus_maestro(false) {
            notas.push(format!("al quitar el bus maestro: {}", e.nombre()));
        }
        notas
    }

    /// Vuelve a tomar la función y levanta las colas.
    pub fn reanudar(&mut self) -> Result<(), Fallo> {
        if matches!(self.aparato.config_leer(0, 2), Ok(0xffff) | Err(_)) {
            self.ausente = true;
            return Err(Fallo::ausente("reanudar"));
        }
        Pci::de(&self.aparato).despertar()?;
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;
        self.suspendido = false;
        self.volver_a_tomar()?;
        if let Some(id) = self.filtro_wol.take() {
            let mut p = Peticion::nueva(WOL_FILTER_FREE, 32);
            p.u32(20, 1).u16(24, self.puerto_id).u8(26, id);
            self.soltar(p);
        }
        Ok(())
    }

    pub fn apagar(&mut self) {
        if !self.suspendido && !self.ausente {
            self.bajar();
            self.desregistrar();
        }
        // Que el firmware olvide la memoria de contexto antes de devolverla.
        if !self.ausente
            && let Err(f) = self.reiniciar_funcion()
        {
            self.diario.avisar(format!("al soltar la función: {}", f));
        }
        let _ = self.aparato.bus_maestro(false);
    }
}
