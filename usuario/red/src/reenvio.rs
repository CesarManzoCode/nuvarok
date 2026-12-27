//! El reenvío de paquetes entre interfaces, de IPv4 y de IPv6. Está apagado
//! mientras quien arrancó el servicio no lo encienda (`REENVIO`): sin él, un
//! paquete que no va a una dirección propia se descarta, como en cualquier
//! máquina que no es un router. Son funciones de `Servicio`.
//!
//! # Lo que hace con un paquete IPv4 (RFC 1812 5.2 y 4.2.2)
//! - Lo que va a una dirección propia de otra interfaz se entrega aquí, no se reenvía.
//! - Descarta sin decir nada lo que no se puede reenviar: origen `0.0.0.0` o de
//!   multidifusión, destino de multidifusión, de la clase E, difusión limitada o
//!   difusión dirigida de una red conectada (RFC 2644).
//! - Si la vida (TTL) llega a 0, contesta «tiempo excedido» (11, 0); si no hay
//!   ruta, «red inalcanzable» (3, 0); si hay ruta pero es por la misma interfaz
//!   por la que llegó, lo descarta (no manda redirecciones).
//! - Baja el TTL en uno y rehace la suma de la cabecera; conserva las opciones.
//! - Si no cabe en el MTU de la salida: con la bandera «no fragmentar» contesta
//!   «fragmentación necesaria» (3, 4) con el MTU; sin ella lo parte en
//!   fragmentos (sin opciones, con la misma identificación, tipo de servicio y
//!   la bandera de «más fragmentos» y el desplazamiento que ya traía).
//! - Los errores ICMP salen limitados, solo por el primer fragmento y nunca por
//!   otro error ICMP.
//!
//! # Lo que hace con un paquete IPv6 (RFC 8200 y RFC 4443)
//! - Lo que va a una dirección propia de otra interfaz se entrega aquí.
//! - Descarta lo de multidifusión (no es un router de multidifusión) y lo que
//!   va a una dirección de enlace local ajena; un origen de enlace local no
//!   sale de su enlace (ICMPv6 «destino inalcanzable», código 2).
//! - Si el límite de saltos llega a 0, contesta «tiempo excedido» (3, 0); sin
//!   ruta, «destino inalcanzable» (1, 0); por la misma interfaz, lo descarta.
//! - Un router no fragmenta: si no cabe en el MTU de la salida contesta
//!   «paquete demasiado grande» con el MTU (RFC 8201).
//! - Baja el límite de saltos en uno y no toca nada más. Solo examina la
//!   cabecera de salto a salto, que es la única que un router procesa.
//!
//! # Lo que no hace
//! No manda redirecciones, no reenvía multidifusión, no hace traducción de
//! direcciones ni anuncia routers: solo pasa los paquetes por las rutas que ya
//! tiene la pila.

use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;

use red::trama::{
    IP_DIFUSION, Ip4, Ipv4, codigo_inalcanzable, comprobacion, construir_icmp, construir_ipv4, construir_ipv4_fragmento, poner_tos_ipv4, protocolo_ip,
    tipo_icmp,
};
use red::trama6::{FalloExt, Ipv6, es_enlace_local, es_multicast, es_no_especificada, proto6, recorrer_extensiones, tipo_icmp6};

use crate::servicio::{Medio, Origen, Servicio, difusion_dirigida};

/// Un error ICMP de IPv4 nunca se manda por estos tipos (los de error y redirección).
fn es_error_icmp4(tipo: u8) -> bool {
    matches!(tipo, 3 | 4 | 5 | 11 | 12)
}

impl Servicio {
    // --- IPv4 -------------------------------------------------------------------------------------

    /// Reenvía un paquete IPv4 que llegó por `idx` y no iba a esta máquina.
    /// `paquete` es el paquete IP entero, tal como llegó.
    pub fn reenviar4(&mut self, idx: usize, paquete: &[u8], ip: &Ipv4<'_>) {
        let (o, d) = (ip.origen, ip.destino);
        let sin_destino_unico = d[0] >= 224 || d == IP_DIFUSION || d == [0; 4];
        let difusion_conectada = self
            .interfaces
            .iter()
            .any(|i| i.config.as_ref().is_some_and(|c| c.mascara != [255; 4] && d == difusion_dirigida(&c.direccion, &c.mascara)));
        if sin_destino_unico || difusion_conectada || o == [0; 4] || o[0] >= 224 || o[0] == 127 {
            self.descartar4(idx);
            return;
        }
        let total = usize::from(u16::from_be_bytes([paquete[2], paquete[3]])).min(paquete.len());
        let paquete = &paquete[..total];
        if ip.ttl <= 1 {
            self.error4(idx, paquete, ip, tipo_icmp::TIEMPO_EXCEDIDO, 0, [0; 4]);
            self.descartar4(idx);
            return;
        }
        let (salida, salto) = match self.ruta_para(d, 0) {
            Ok(r) => r,
            Err(_) => {
                self.error4(idx, paquete, ip, tipo_icmp::DESTINO_INALCANZABLE, codigo_inalcanzable::RED, [0; 4]);
                self.descartar4(idx);
                return;
            }
        };
        if salida == idx || matches!(self.interfaces[salida].medio, Medio::Bucle) {
            self.descartar4(idx);
            return;
        }
        let mtu = usize::from(self.interfaces[salida].mtu);
        let ihl = usize::from(paquete[0] & 0x0f) * 4;
        if paquete.len() <= mtu {
            let mut p = paquete.to_vec();
            p[8] = ip.ttl - 1;
            p[10] = 0;
            p[11] = 0;
            let suma = comprobacion(&p[..ihl]);
            p[10..12].copy_from_slice(&suma.to_be_bytes());
            self.mandar4(salida, salto, p);
            return;
        }
        if ip.no_fragmentar {
            let mtu16 = mtu.min(usize::from(u16::MAX)) as u16;
            let mut resto = [0u8; 4];
            resto[2..].copy_from_slice(&mtu16.to_be_bytes());
            self.error4(idx, paquete, ip, tipo_icmp::DESTINO_INALCANZABLE, codigo_inalcanzable::FRAGMENTACION, resto);
            self.descartar4(idx);
            return;
        }
        // Se parte en trozos de un múltiplo de 8 bytes, sin opciones.
        let por_trozo = ((mtu.saturating_sub(20)) / 8) * 8;
        if por_trozo == 0 {
            self.descartar4(idx);
            return;
        }
        let base = ip.desplazamiento;
        let mut pos = 0usize;
        while pos < ip.carga.len() {
            let fin = (pos + por_trozo).min(ip.carga.len());
            let ultimo = fin == ip.carga.len();
            let mas = !ultimo || ip.mas_fragmentos;
            let desplazamiento = ((base + pos) / 8) as u16;
            let mut f = construir_ipv4_fragmento(&o, &d, ip.protocolo, ip.ttl - 1, ip.identificacion, false, mas, desplazamiento, &ip.carga[pos..fin]);
            poner_tos_ipv4(&mut f, ip.tos);
            self.mandar4(salida, salto, f);
            pos = fin;
        }
    }

    fn mandar4(&mut self, salida: usize, salto: Ip4, paquete: Vec<u8>) {
        match self.enviar_ip(salida, salto, false, paquete, Origen::Ninguno) {
            Ok(()) => self.reenviados4 += 1,
            Err(_) => self.descartados4 += 1,
        }
    }

    fn descartar4(&mut self, idx: usize) {
        self.interfaces[idx].est.descartadas += 1;
        self.descartados4 += 1;
    }

    /// Un error ICMP de IPv4 para quien mandó `paquete`: solo si el origen es una máquina de verdad,
    /// por el primer fragmento, nunca por otro error ICMP y sin pasar del tope de frecuencia.
    pub(crate) fn error4(&mut self, _idx: usize, paquete: &[u8], ip: &Ipv4<'_>, tipo: u8, codigo: u8, resto: [u8; 4]) {
        let o = ip.origen;
        if o == [0; 4] || o == IP_DIFUSION || o[0] >= 224 || o[0] == 127 || ip.desplazamiento != 0 {
            return;
        }
        if ip.protocolo == protocolo_ip::ICMP && ip.carga.first().is_some_and(|t| es_error_icmp4(*t)) {
            return;
        }
        if !self.limite_icmp4.tomar(monotonico()) {
            return;
        }
        let ihl = usize::from(paquete[0] & 0x0f) * 4;
        let citado = &paquete[..paquete.len().min(ihl + 8)];
        let mensaje = construir_icmp(tipo, codigo, resto, citado);
        let Ok((salida, salto)) = self.ruta_para(o, 0) else { return };
        let Some(propia) = self.interfaces[salida].config.as_ref().map(|c| c.direccion) else { return };
        let id = self.siguiente_id_ip();
        let p = construir_ipv4(&propia, &o, protocolo_ip::ICMP, 64, id, &mensaje);
        let _ = self.enviar_ip(salida, salto, false, p, Origen::Ninguno);
    }

    // --- IPv6 -------------------------------------------------------------------------------------

    /// Reenvía un paquete IPv6 que llegó por `idx` y no iba a esta máquina.
    pub fn reenviar6(&mut self, idx: usize, datos: &[u8], ip: &Ipv6<'_>) {
        if es_no_especificada(&ip.origen) || es_multicast(&ip.destino) || es_enlace_local(&ip.destino) {
            self.descartar6(idx);
            return;
        }
        if es_enlace_local(&ip.origen) {
            // «Más allá del ámbito de la dirección de origen» (RFC 4443 3.1, código 2).
            self.enviar_error6(idx, datos, tipo_icmp6::DESTINO_INALCANZABLE, 2, [0; 4]);
            self.descartar6(idx);
            return;
        }
        // De las cabeceras de extensión un router solo mira la de salto a salto.
        if ip.siguiente == proto6::SALTO_A_SALTO {
            match recorrer_extensiones(ip.siguiente, ip.carga, 40) {
                Ok(_) => {}
                Err(FalloExt::Descartar(_)) => {
                    self.descartar6(idx);
                    return;
                }
                Err(FalloExt::Parametro { codigo, puntero, solo_unicast }) => {
                    if !(solo_unicast && es_multicast(&ip.destino)) {
                        self.enviar_error6(idx, datos, tipo_icmp6::PROBLEMA_PARAMETRO, codigo, puntero.to_be_bytes());
                    }
                    self.descartar6(idx);
                    return;
                }
            }
        }
        if ip.limite <= 1 {
            self.enviar_error6(idx, datos, tipo_icmp6::TIEMPO_EXCEDIDO, 0, [0; 4]);
            self.descartar6(idx);
            return;
        }
        let (salida, salto) = match self.ruta6_para(&ip.destino, 0, 0) {
            Ok(r) => r,
            Err(_) => {
                self.enviar_error6(idx, datos, tipo_icmp6::DESTINO_INALCANZABLE, 0, [0; 4]);
                self.descartar6(idx);
                return;
            }
        };
        if salida == idx || matches!(self.interfaces[salida].medio, Medio::Bucle) {
            self.descartar6(idx);
            return;
        }
        let total = 40 + ip.carga.len();
        let mtu = self.mtu_efectiva6(salida, &ip.destino);
        if total > mtu {
            self.enviar_error6(idx, datos, tipo_icmp6::PAQUETE_GRANDE, 0, (mtu as u32).to_be_bytes());
            self.descartar6(idx);
            return;
        }
        let mut p = datos[..total].to_vec();
        p[7] = ip.limite - 1;
        match self.enviar_ip6(salida, salto, p, Origen::Ninguno) {
            Ok(()) => self.reenviados6 += 1,
            Err(_) => self.descartados6 += 1,
        }
    }

    fn descartar6(&mut self, idx: usize) {
        self.interfaces[idx].est.descartadas += 1;
        self.descartados6 += 1;
    }
}
