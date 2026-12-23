//! Descubrimiento de vecinos y routers (RFC 4861), configuración automática de
//! direcciones sin estado (SLAAC, RFC 4862) con identificadores opacos estables
//! (RFC 7217) y direcciones temporales de privacidad (RFC 8981), prueba de
//! direcciones duplicadas (DAD) y multidifusión necesaria para todo eso (MLDv2,
//! RFC 3810, con vuelta a MLDv1 si el router consulta con la versión vieja).
//! Son funciones de `Servicio`; los datos viven en `Estado6` (`pila6.rs`).
//!
//! # Lo que hace
//! - **Interfaz arriba**: crea la dirección de enlace local (`fe80::/64` con un
//!   identificador de RFC 7217), se une a `ff02::1` y al grupo de nodo solicitado
//!   de cada dirección, somete cada dirección a DAD (una sonda tras un retardo
//!   aleatorio de hasta 1 s, RetransTimer de espera) y, con la de enlace local
//!   ya usable, pide anuncios de router (hasta 3 solicitudes, cada 4 s).
//! - **DAD**: una dirección repetida de enlace local se rehace con otro
//!   identificador (`DAD_Counter`, hasta 3 veces) y, si sigue repetida, IPv6 se
//!   apaga en la interfaz con el motivo a la vista; una de SLAAC o temporal se
//!   rehace igual y se abandona; una de DHCPv6 se declina (`DECLINE`); una manual
//!   se quita. También se detecta la prueba de otro nodo por la misma dirección.
//! - **Anuncios de router**: lista de routers con su vida y su preferencia,
//!   prefijos en el enlace y de SLAAC (con la regla de las 2 horas contra anuncios
//!   falsos), MTU del enlace, límite de saltos, ReachableTime, RetransTimer, rutas
//!   (RFC 4191), servidores DNS (RDNSS, RFC 8106; la lista de búsqueda se cuenta
//!   y no se usa) y las banderas M y O que ponen en marcha DHCPv6.
//! - **Vecinos**: caché con los estados de RFC 4861 7.3 (incompleto, alcanzable,
//!   obsoleto, retardo, sondeo), hasta 3 solicitudes por vecino, una cola de 8
//!   paquetes por vecino que espera y tope de 64 vecinos; solicitudes de vecino
//!   contestadas con anuncios; anuncios que actualizan la caché con las reglas de
//!   solicitado y sobrescribir; redirecciones aceptadas solo del primer salto
//!   actual y con destino en el enlace o el router de enlace local.
//! - **Privacidad**: junto a la dirección estable de cada prefijo se crea una
//!   temporal (vida válida 2 días, preferida 1 día menos un desfase aleatorio de
//!   hasta 10 min); 5 s antes de que la preferida deje de serlo se genera la
//!   sucesora, y la vieja queda deprecada hasta que vence. El origen de lo
//!   nuevo es la temporal (RFC 6724 regla 7).
//! - **MLD**: se informa cada grupo unido (salvo `ff02::1`) con 2 informes de
//!   cambio de estado separados 1 s, se contestan las consultas generales y
//!   específicas con un informe de estado actual tras un retardo aleatorio dentro
//!   del máximo que pide el router, y se sale de un grupo con su aviso.
//!
//! # Lo que no hace
//! No es un router: no envía anuncios ni contesta solicitudes de router (el
//! reenvío de paquetes, si se enciende, está en `reenvio.rs`). No usa DAD
//! optimista. El secreto de los identificadores estables (RFC 7217) lo puede
//! entregar quien arranca el servicio (`SECRETO6`). No
//! aprovecha la confirmación de alcance de las capas superiores (TCP): el
//! alcance se vuelve a comprobar por sondeo cuando una entrada envejece.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;

use red::protocolo::{estado_direccion6, origen_direccion6};
use red::trama::{DirIp, Ip6, Mac};
use red::trama6::{
    Icmp6, InfoPrefijo, Ipv6, MAX_ERROR_ICMP6, MLD_ROUTERS, NO_ESPECIFICADA, SALTO_ALERTA_ROUTER, TODOS_NODOS, TODOS_ROUTERS,
    aplicar_prefijo, bandera_na, bandera_ra, construir_icmp6, construir_informe_mld2, construir_ipv6, es_enlace_local, es_multicast,
    es_no_especificada, leer_consulta_mld, leer_opciones_nd, mac_de_grupo, objetivo_nd, opcion_enlace, opcion_nd, preferencia_de,
    proto6, registro_mld, solicitado_de, texto_ip6, tipo_icmp6,
};

use crate::pila6::{
    Dir6, MAX_DIRS6, MAX_ESPERA_VECINO, MAX_PREFIJOS6, MAX_RDNSS6, MAX_REDIRECCIONES6, MAX_ROUTERS6, MAX_RUTAS_RA6, MAX_VECINOS6, Prefijo6,
    Redireccion6, Router6, RutaAnunciada6, Vecino6, estado_vecino, quedan_s, vence_en,
};
use crate::servicio::{Medio, Origen, SEGUNDO, Servicio};
use crate::siphash::siphash24;

/// DupAddrDetectTransmits (RFC 4862 5.1).
const SONDAS_DAD: u8 = 1;
/// Cuántas veces se rehace una dirección repetida antes de rendirse (RFC 7217 6).
const REINTENTOS_DAD: u8 = 3;
/// MAX_RTR_SOLICITATIONS y RTR_SOLICITATION_INTERVAL (RFC 4861 10).
const SOLICITUDES_ROUTER: u8 = 3;
const INTERVALO_SOLICITUD_ROUTER: i64 = 4 * SEGUNDO;
/// MAX_MULTICAST_SOLICIT: solicitudes de vecino antes de rendirse.
const SOLICITUDES_VECINO: u8 = 3;
/// DELAY_FIRST_PROBE_TIME.
const RETARDO_PRIMERA_SONDA: i64 = 5 * SEGUNDO;
/// Vida de las direcciones temporales (RFC 8981 3.8).
const TEMP_VALIDA_S: u32 = 2 * 86_400;
const TEMP_PREFERIDA_S: u32 = 86_400;
/// MAX_DESYNC_FACTOR y REGEN_ADVANCE.
const MAX_DESFASE_S: u32 = 600;
const AVANCE_REGENERACION: i64 = 5 * SEGUNDO;
/// Las 2 horas de la regla contra anuncios falsos de prefijo (RFC 4862 5.5.3 e).
const DOS_HORAS_S: u32 = 7200;
/// Cuánto se queda en MLDv1 tras una consulta de esa versión (RFC 3810 9.12).
const VIGENCIA_MLD_V1: i64 = 260 * SEGUNDO;
/// Informes de cambio de estado de MLD y su separación.
const INFORMES_MLD: u8 = 2;
const INTERVALO_MLD: i64 = SEGUNDO;

/// Un cambio de pertenencia a un grupo que falta informar.
#[derive(Clone, Debug)]
pub struct CambioMld {
    pub grupo: Ip6,
    pub entra: bool,
    pub restantes: u8,
    pub proximo: i64,
}

/// El estado de MLD de una interfaz.
#[derive(Default)]
pub struct Mld6 {
    /// Hasta cuándo se contesta en MLDv1 (0 = MLDv2).
    pub v1_hasta: i64,
    /// Cuándo se contesta una consulta general (0 = no hay).
    pub general_en: i64,
    /// Consultas de un grupo por contestar.
    pub pendientes: Vec<(Ip6, i64)>,
    pub cambios: Vec<CambioMld>,
}

impl Mld6 {
    fn proximo(&self) -> i64 {
        let mut m = i64::MAX;
        if self.general_en != 0 {
            m = m.min(self.general_en);
        }
        for (_, t) in &self.pendientes {
            m = m.min(*t);
        }
        for c in &self.cambios {
            m = m.min(c.proximo);
        }
        m
    }
}

/// `true` si el identificador de interfaz está reservado (RFC 5453, 4291 2.6.1, ISATAP).
fn iid_reservado(iid: &[u8; 8]) -> bool {
    *iid == [0; 8] || iid[..4] == [0x02, 0x00, 0x5e, 0xfe] || (iid[..7] == [0xfd, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff] && iid[7] >= 0x80)
}

fn con_iid(prefijo: &Ip6, iid: &[u8; 8]) -> Ip6 {
    let mut a = [0u8; 16];
    a[..8].copy_from_slice(&prefijo[..8]);
    a[8..].copy_from_slice(iid);
    a
}

impl Servicio {
    /// Un número al azar en `0..max` (en nanosegundos).
    fn azar_hasta(&mut self, max: i64) -> i64 {
        if max <= 0 {
            return 0;
        }
        let v = (u64::from(self.tcp.azar.u32()) << 32) | u64::from(self.tcp.azar.u32());
        (v % max as u64) as i64
    }

    // --- Identificadores -------------------------------------------------------------------------

    /// El identificador opaco estable de una dirección (RFC 7217): un hash con
    /// clave del prefijo, de la interfaz y del contador de repeticiones.
    fn iid_opaco(&self, idx: usize, prefijo: &Ip6, contador: u8) -> [u8; 8] {
        let i = &self.interfaces[idx];
        let mut intento = 0u8;
        loop {
            let mut datos = Vec::with_capacity(32);
            datos.extend_from_slice(&prefijo[..8]);
            datos.extend_from_slice(&i.mac);
            datos.extend_from_slice(i.nombre.as_bytes());
            datos.push(contador);
            datos.push(intento);
            let h = siphash24(&i.v6.secreto, &datos).to_be_bytes();
            if !iid_reservado(&h) || intento == 255 {
                return h;
            }
            intento += 1;
        }
    }

    /// Un identificador al azar para una dirección temporal (RFC 8981 3.3.1).
    fn iid_temporal(&mut self) -> [u8; 8] {
        loop {
            let mut b = [0u8; 8];
            self.tcp.azar.bytes(&mut b);
            // El bit «universal» en 0: no es un identificador globalmente único.
            b[0] &= !0x02;
            if !iid_reservado(&b) {
                return b;
            }
        }
    }

    // --- Direcciones --------------------------------------------------------------------------------

    /// Agrega una dirección en prueba de duplicado. Devuelve su posición.
    #[allow(clippy::too_many_arguments)]
    pub fn agregar_dir6(
        &mut self,
        idx: usize,
        dir: Ip6,
        largo: u8,
        origen: u8,
        preferida_hasta: i64,
        valida_hasta: i64,
        prefijo: Ip6,
        contador_dad: u8,
    ) -> Result<usize, u32> {
        let ahora = monotonico();
        if let Some(p) = self.interfaces[idx].v6.buscar(&dir) {
            // Ya estaba: se renuevan sus vidas.
            let d = &mut self.interfaces[idx].v6.dirs[p];
            d.preferida_hasta = preferida_hasta;
            d.valida_hasta = valida_hasta;
            return Ok(p);
        }
        if self.interfaces[idx].v6.dirs.len() >= MAX_DIRS6 {
            return Err(red::protocolo::motivo::LIMITE);
        }
        let retardo = self.azar_hasta(SEGUNDO);
        let regenerar_en = if origen == origen_direccion6::TEMPORAL {
            preferida_hasta.saturating_sub(AVANCE_REGENERACION)
        } else {
            0
        };
        self.interfaces[idx].v6.dirs.push(Dir6 {
            dir,
            largo,
            origen,
            estado: estado_direccion6::TENTATIVA,
            preferida_hasta,
            valida_hasta,
            dad_enviadas: 0,
            dad_proximo: ahora + retardo,
            contador_dad,
            prefijo,
            creada: ahora,
            sucesora: false,
            regenerar_en,
        });
        self.sincronizar_grupos(idx);
        Ok(self.interfaces[idx].v6.dirs.len() - 1)
    }

    /// Quita la dirección de la posición `pos`.
    pub fn quitar_dir6(&mut self, idx: usize, pos: usize) {
        if pos >= self.interfaces[idx].v6.dirs.len() {
            return;
        }
        let d = self.interfaces[idx].v6.dirs.remove(pos);
        let nombre = self.interfaces[idx].nombre.clone();
        self.interfaces[idx].anotar(format!("IPv6: se quitó la dirección {} ({})", texto_ip6(&d.dir), nombre));
        self.sincronizar_grupos(idx);
        self.avisar_direcciones6(idx);
    }

    /// Une a los grupos que hacen falta y sale de los que sobran: `ff02::1` y el de nodo solicitado de cada dirección.
    pub fn sincronizar_grupos(&mut self, idx: usize) {
        let ahora = monotonico();
        let arriba = self.interfaces[idx].enlace.arriba && self.interfaces[idx].v6.activo;
        let mut deseados: Vec<Ip6> = Vec::new();
        if arriba {
            deseados.push(TODOS_NODOS);
            for d in &self.interfaces[idx].v6.dirs {
                let g = solicitado_de(&d.dir);
                if !deseados.contains(&g) {
                    deseados.push(g);
                }
            }
            // Los que pidieron los sockets.
            let id = self.interfaces[idx].id;
            for (g, interfaz) in self.sockets.iter().flat_map(|s| s.grupos.iter()) {
                if let DirIp::V6(g) = g
                    && *interfaz == id
                    && !deseados.contains(g)
                {
                    deseados.push(*g);
                }
            }
        }
        let actuales = self.interfaces[idx].v6.grupos.clone();
        for g in &deseados {
            if !actuales.contains(g) {
                self.interfaces[idx].v6.grupos.push(*g);
                if *g != TODOS_NODOS {
                    let proximo = ahora + self.azar_hasta(SEGUNDO);
                    self.interfaces[idx].v6.mld.cambios.push(CambioMld { grupo: *g, entra: true, restantes: INFORMES_MLD, proximo });
                }
            }
        }
        for g in actuales {
            if !deseados.contains(&g) {
                self.interfaces[idx].v6.grupos.retain(|x| *x != g);
                let m = &mut self.interfaces[idx].v6.mld;
                m.cambios.retain(|c| c.grupo != g);
                m.pendientes.retain(|(x, _)| *x != g);
                if g != TODOS_NODOS && self.interfaces[idx].enlace.arriba {
                    self.interfaces[idx].v6.mld.cambios.push(CambioMld { grupo: g, entra: false, restantes: INFORMES_MLD, proximo: ahora });
                }
            }
        }
    }

    /// La dirección de enlace local de la interfaz, creándola si falta.
    fn asegurar_enlace_local(&mut self, idx: usize) {
        if self.interfaces[idx].v6.dirs.iter().any(|d| d.origen == origen_direccion6::ENLACE_LOCAL) {
            return;
        }
        self.crear_enlace_local(idx, 0);
    }

    fn crear_enlace_local(&mut self, idx: usize, contador: u8) {
        let prefijo = {
            let mut p = [0u8; 16];
            p[0] = 0xfe;
            p[1] = 0x80;
            p
        };
        let iid = self.iid_opaco(idx, &prefijo, contador);
        let dir = con_iid(&prefijo, &iid);
        let _ = self.agregar_dir6(idx, dir, 64, origen_direccion6::ENLACE_LOCAL, i64::MAX, i64::MAX, prefijo, contador);
    }

    // --- Estado de la interfaz ------------------------------------------------------------------------

    /// Borra lo que se aprendió de la red: vecinos, routers, prefijos, rutas y servidores.
    fn v6_olvidar_red(&mut self, idx: usize) {
        let v = &mut self.interfaces[idx].v6;
        let esperas: Vec<(Vec<u8>, Origen)> = v.vecinos.iter_mut().flat_map(|n| core::mem::take(&mut n.espera)).collect();
        v.vecinos.clear();
        v.routers.retain(|r| !r.anunciado);
        v.prefijos.clear();
        v.rutas.clear();
        v.redirecciones.clear();
        v.rdnss.clear();
        v.dnssl.clear();
        v.administrada = false;
        v.otra = false;
        v.mtu_enlace = 0;
        v.hop_limit = crate::pila6::LIMITE_POR_OMISION;
        v.ra_visto = false;
        v.rs_enviados = 0;
        v.rs_proximo = 0;
        v.mld = Mld6::default();
        for (p, o) in esperas {
            self.fallar_origen(o, red::protocolo::motivo::SIN_ENLACE, &p);
        }
    }

    /// El enlace volvió (o se acaba de conocer): se rehace la configuración de IPv6.
    pub fn v6_enlace_arriba(&mut self, idx: usize) {
        if matches!(self.interfaces[idx].medio, Medio::Bucle) || self.interfaces[idx].v6.apagado_por_usuario {
            return;
        }
        if usize::from(self.interfaces[idx].mtu) < red::trama6::MTU_MINIMO6 {
            self.interfaces[idx].v6.activo = false;
            let mtu = self.interfaces[idx].mtu;
            self.interfaces[idx].anotar(format!("IPv6: la interfaz tiene MTU {} y IPv6 necesita al menos 1280; queda apagado", mtu));
            return;
        }
        if self.interfaces[idx].v6.enlace_local_repetida {
            // Un enlace nuevo puede ser otra red: se vuelve a intentar.
            self.interfaces[idx].v6.enlace_local_repetida = false;
        }
        let ahora = monotonico();
        self.v6_olvidar_red(idx);
        self.interfaces[idx].v6.activo = true;
        self.interfaces[idx].v6.iniciado = true;
        self.dhcp6_reiniciar(idx);
        // Lo que sobrevive (enlace local y manuales) vuelve a pasar por DAD: la red puede ser otra.
        for k in 0..self.interfaces[idx].v6.dirs.len() {
            let retardo = self.azar_hasta(SEGUNDO);
            let d = &mut self.interfaces[idx].v6.dirs[k];
            d.estado = estado_direccion6::TENTATIVA;
            d.dad_enviadas = 0;
            d.dad_proximo = ahora + retardo;
        }
        self.asegurar_enlace_local(idx);
        self.interfaces[idx].v6.grupos.clear();
        self.sincronizar_grupos(idx);
        self.interfaces[idx].anotar(format!("IPv6: enlace arriba; se prueba la dirección de enlace local y se piden anuncios de router"));
    }

    /// Cayó el enlace: lo aprendido de la red ya no vale.
    pub fn v6_enlace_abajo(&mut self, idx: usize) {
        if matches!(self.interfaces[idx].medio, Medio::Bucle) {
            return;
        }
        self.v6_olvidar_red(idx);
        self.dhcp6_reiniciar(idx);
        let v = &mut self.interfaces[idx].v6;
        v.dirs.retain(|d| matches!(d.origen, origen_direccion6::ENLACE_LOCAL | origen_direccion6::MANUAL));
        v.grupos.clear();
        for d in v.dirs.iter_mut() {
            d.estado = estado_direccion6::TENTATIVA;
        }
        self.avisar_direcciones6(idx);
    }

    /// `REANUDADO` sin que el enlace haya caído: la red pudo cambiar mientras dormía.
    pub fn v6_revalidar(&mut self, idx: usize) {
        if !self.usable6(idx) {
            return;
        }
        let ahora = monotonico();
        // Los vecinos se vuelven a comprobar al usarse y los routers se vuelven a pedir.
        for n in self.interfaces[idx].v6.vecinos.iter_mut() {
            if n.estado == estado_vecino::ALCANZABLE {
                n.estado = estado_vecino::OBSOLETO;
                n.proximo = 0;
            }
        }
        let retardo = self.azar_hasta(SEGUNDO);
        let v = &mut self.interfaces[idx].v6;
        v.rs_enviados = 0;
        v.ra_visto = false;
        v.rs_proximo = ahora + retardo;
        // Informes de membresía nuevos: el router pudo olvidarlos.
        let grupos: Vec<Ip6> = v.grupos.iter().copied().filter(|g| *g != TODOS_NODOS).collect();
        for g in grupos {
            let proximo = ahora + retardo;
            self.interfaces[idx].v6.mld.cambios.push(CambioMld { grupo: g, entra: true, restantes: INFORMES_MLD, proximo });
        }
        self.dhcp6_confirmar(idx);
        self.interfaces[idx].anotar(format!("IPv6: reanudó; se piden anuncios de router y se confirma la configuración"));
    }

    /// `CONFIG6` REINICIAR.
    pub fn v6_reiniciar(&mut self, idx: usize) {
        self.dhcp6_liberar(idx);
        if self.interfaces[idx].enlace.arriba {
            self.v6_enlace_abajo(idx);
            self.v6_enlace_arriba(idx);
        } else {
            self.v6_enlace_abajo(idx);
        }
    }

    /// El secreto de RFC 7217 cambió (lo entregó quien arrancó el servicio): las direcciones que se
    /// formaron con el anterior (enlace local y SLAAC) se rehacen con el nuevo.
    pub fn v6_cambiar_secreto(&mut self, secreto: [u8; 16]) {
        self.secreto6 = secreto;
        for idx in 0..self.interfaces.len() {
            self.interfaces[idx].v6.secreto = secreto;
            if matches!(self.interfaces[idx].medio, Medio::Bucle) {
                continue;
            }
            if !self.interfaces[idx].v6.iniciado {
                continue;
            }
            // Si hay un arrendamiento de DHCPv6 se suelta desde la dirección de enlace que aún existe.
            self.dhcp6_liberar(idx);
            let mut k = 0;
            while k < self.interfaces[idx].v6.dirs.len() {
                if self.interfaces[idx].v6.dirs[k].origen == origen_direccion6::ENLACE_LOCAL {
                    self.quitar_dir6(idx, k);
                } else {
                    k += 1;
                }
            }
            self.interfaces[idx].v6.enlace_local_repetida = false;
            self.v6_enlace_abajo(idx);
            if self.interfaces[idx].enlace.arriba {
                self.v6_enlace_arriba(idx);
            }
            self.interfaces[idx].anotar(alloc::string::String::from("IPv6: el secreto de los identificadores cambió; las direcciones se rehicieron"));
        }
    }

    /// `CONFIG6` ACTIVAR.
    pub fn v6_activar_usuario(&mut self, idx: usize, activar: bool) {
        self.interfaces[idx].v6.apagado_por_usuario = !activar;
        if activar {
            if self.interfaces[idx].enlace.arriba {
                self.v6_enlace_arriba(idx);
            }
        } else {
            self.dhcp6_liberar(idx);
            self.v6_enlace_abajo(idx);
            let v = &mut self.interfaces[idx].v6;
            v.activo = false;
            v.dirs.clear();
        }
    }

    /// `CONFIG6` PRIVACIDAD.
    pub fn v6_privacidad(&mut self, idx: usize, activar: bool) {
        self.interfaces[idx].v6.privacidad = activar;
        if activar {
            let estables: Vec<(Ip6, i64, i64)> = self.interfaces[idx]
                .v6
                .dirs
                .iter()
                .filter(|d| d.origen == origen_direccion6::SLAAC)
                .map(|d| (d.prefijo, d.preferida_hasta, d.valida_hasta))
                .collect();
            for (p, pref, val) in estables {
                self.nueva_temporal(idx, p, pref, val);
            }
        } else {
            let mut k = 0;
            while k < self.interfaces[idx].v6.dirs.len() {
                if self.interfaces[idx].v6.dirs[k].origen == origen_direccion6::TEMPORAL {
                    self.quitar_dir6(idx, k);
                } else {
                    k += 1;
                }
            }
        }
    }

    /// `CONFIG6` FIJAR_DIRECCION.
    pub fn v6_fijar_direccion(&mut self, idx: usize, dir: Ip6, largo: u8) -> Result<(), u32> {
        let ahora = monotonico();
        let _ = ahora;
        if es_enlace_local(&dir) {
            // Una de enlace local fija reemplaza la automática.
            let mut k = 0;
            while k < self.interfaces[idx].v6.dirs.len() {
                if self.interfaces[idx].v6.dirs[k].origen == origen_direccion6::ENLACE_LOCAL {
                    self.quitar_dir6(idx, k);
                } else {
                    k += 1;
                }
            }
        }
        if !self.interfaces[idx].v6.activo {
            self.interfaces[idx].v6.apagado_por_usuario = false;
            self.interfaces[idx].v6.activo = true;
        }
        let prefijo = aplicar_prefijo(&dir, u32::from(largo));
        self.agregar_dir6(idx, dir, largo, origen_direccion6::MANUAL, i64::MAX, i64::MAX, prefijo, 0)?;
        self.interfaces[idx].anotar(format!("IPv6: dirección fija {}/{}", texto_ip6(&dir), largo));
        Ok(())
    }

    /// `CONFIG6` QUITAR_DIRECCION.
    pub fn v6_quitar_direccion(&mut self, idx: usize, dir: &Ip6) -> Result<(), u32> {
        let Some(p) = self.interfaces[idx].v6.buscar(dir) else { return Err(red::protocolo::motivo::SIN_DIRECCION) };
        if self.interfaces[idx].v6.dirs[p].origen == origen_direccion6::DHCP6 {
            self.dhcp6_liberar(idx);
        }
        self.quitar_dir6(idx, p);
        Ok(())
    }

    /// `CONFIG6` FIJAR_PUERTA.
    pub fn v6_fijar_puerta(&mut self, idx: usize, ip: Ip6, vigencia_s: u32) {
        let ahora = monotonico();
        let vence = vence_en(ahora, if vigencia_s == 0 { u32::MAX } else { vigencia_s });
        let v = &mut self.interfaces[idx].v6;
        v.routers.retain(|r| r.ip != ip);
        if v.routers.len() < MAX_ROUTERS6 {
            v.routers.push(Router6 { ip, vence, preferencia: 1, anunciado: false });
        }
    }

    /// `CONFIG6` FORZAR_DHCP6.
    pub fn v6_forzar_dhcp6(&mut self, idx: usize, forzar: bool) {
        self.interfaces[idx].v6.forzar_dhcp6 = forzar;
        self.dhcp6_evaluar(idx);
    }

    /// Pide (o deja de pedir) un prefijo delegado a DHCPv6; con una sesión en marcha, la rehace.
    pub fn v6_pedir_prefijo(&mut self, idx: usize, pedir: bool) {
        if self.interfaces[idx].v6.pedir_prefijo == pedir {
            return;
        }
        self.interfaces[idx].v6.pedir_prefijo = pedir;
        if !pedir {
            self.dhcp6_liberar(idx);
        } else {
            self.dhcp6_reiniciar(idx);
        }
        self.dhcp6_evaluar(idx);
    }

    /// Ofrece o no la «confirmación rápida» en los `SOLICIT` que vengan.
    pub fn v6_rapid_commit(&mut self, idx: usize, ofrecer: bool) {
        self.interfaces[idx].v6.rapid_commit = ofrecer;
    }

    // --- Mensajes de ND -------------------------------------------------------------------------------

    /// Arma y envía un mensaje de ND (límite de saltos 255) por la interfaz.
    fn enviar_nd(&mut self, idx: usize, origen: Ip6, destino: Ip6, tipo: u8, resto: [u8; 4], carga: &[u8], mac_destino: Option<Mac>) {
        let msg = construir_icmp6(&origen, &destino, tipo, 0, resto, carga);
        let paquete = construir_ipv6(&origen, &destino, proto6::ICMP6, 255, 0, 0, &msg);
        let mac = mac_destino.unwrap_or_else(|| mac_de_grupo(&destino));
        let _ = self.enviar_directo6(idx, &mac, &paquete);
    }

    /// Solicitud de vecino (también las sondas de DAD, desde `::`).
    fn enviar_ns(&mut self, idx: usize, origen: Ip6, destino: Ip6, objetivo: &Ip6, mac_destino: Option<Mac>) {
        let mut carga = objetivo.to_vec();
        if !es_no_especificada(&origen) {
            carga.extend_from_slice(&opcion_enlace(opcion_nd::ENLACE_ORIGEN, &self.interfaces[idx].mac));
        }
        self.interfaces[idx].v6.cont.ns_tx += 1;
        self.enviar_nd(idx, origen, destino, tipo_icmp6::SOLICITUD_VECINO, [0; 4], &carga, mac_destino);
    }

    /// Anuncio de vecino sobre `objetivo` (una dirección propia).
    fn enviar_na(&mut self, idx: usize, destino: Ip6, objetivo: &Ip6, solicitado: bool, mac_destino: Option<Mac>) {
        let mut flags = bandera_na::SOBRESCRIBIR;
        if solicitado {
            flags |= bandera_na::SOLICITADO;
        }
        let mut carga = objetivo.to_vec();
        carga.extend_from_slice(&opcion_enlace(opcion_nd::ENLACE_DESTINO, &self.interfaces[idx].mac));
        self.interfaces[idx].v6.cont.na_tx += 1;
        self.enviar_nd(idx, *objetivo, destino, tipo_icmp6::ANUNCIO_VECINO, [flags, 0, 0, 0], &carga, mac_destino);
    }

    /// Solicitud de router.
    fn enviar_rs(&mut self, idx: usize) {
        let origen = self.interfaces[idx].v6.enlace_local().unwrap_or(NO_ESPECIFICADA);
        let carga: Vec<u8> = if es_no_especificada(&origen) {
            Vec::new()
        } else {
            opcion_enlace(opcion_nd::ENLACE_ORIGEN, &self.interfaces[idx].mac).to_vec()
        };
        self.interfaces[idx].v6.cont.rs_tx += 1;
        self.enviar_nd(idx, origen, TODOS_ROUTERS, tipo_icmp6::SOLICITUD_ROUTER, [0; 4], &carga, None);
    }

    // --- Vecinos --------------------------------------------------------------------------------------

    /// El tiempo de alcance sorteado: entre 0,5 y 1,5 veces ReachableTime (RFC 4861 6.3.2).
    fn tiempo_alcanzable(&mut self, idx: usize) -> i64 {
        let base = i64::from(self.interfaces[idx].v6.alcanzable_ms) * 1_000_000;
        base / 2 + self.azar_hasta(base.max(1))
    }

    /// Resuelve el vecino `salto` y le envía el paquete (o lo pone a esperar).
    pub fn resolver_vecino(&mut self, idx: usize, salto: Ip6, paquete: Vec<u8>, origen: Origen) -> Result<(), u32> {
        let ahora = monotonico();
        let mac = self.interfaces[idx].mac;
        if let Some(pos) = self.interfaces[idx].v6.vecinos.iter().position(|n| n.ip == salto) {
            let n = &mut self.interfaces[idx].v6.vecinos[pos];
            n.ultimo_uso = ahora;
            if n.estado == estado_vecino::INCOMPLETO {
                if n.espera.len() >= MAX_ESPERA_VECINO {
                    return Err(red::protocolo::motivo::COLA_LLENA);
                }
                n.espera.push((paquete, origen));
                return Ok(());
            }
            let destino = n.mac;
            if n.estado == estado_vecino::OBSOLETO {
                n.estado = estado_vecino::RETARDO;
                n.proximo = ahora + RETARDO_PRIMERA_SONDA;
            }
            return self.enviar_trama(
                idx,
                red::trama::construir_ethernet(&destino, &mac, red::trama::tipo_ethernet::IPV6, &paquete),
            );
        }
        // Un vecino nuevo: hace falta lugar y un origen para la solicitud.
        if self.interfaces[idx].v6.vecinos.len() >= MAX_VECINOS6 {
            let quitar = self.interfaces[idx]
                .v6
                .vecinos
                .iter()
                .enumerate()
                .filter(|(_, n)| n.estado != estado_vecino::INCOMPLETO)
                .min_by_key(|(_, n)| n.ultimo_uso)
                .map(|(k, _)| k);
            match quitar {
                Some(k) => {
                    self.interfaces[idx].v6.vecinos.remove(k);
                }
                None => return Err(red::protocolo::motivo::COLA_LLENA),
            }
        }
        let origen_ns = if paquete.len() >= 24 {
            let mut o = [0u8; 16];
            o.copy_from_slice(&paquete[8..24]);
            if self.interfaces[idx].v6.dirs.iter().any(|d| d.dir == o && d.estado != estado_direccion6::TENTATIVA) {
                Some(o)
            } else {
                None
            }
        } else {
            None
        };
        let origen_ns = origen_ns.or_else(|| self.interfaces[idx].v6.enlace_local()).ok_or(red::protocolo::motivo::SIN_DIRECCION)?;
        let retrans = i64::from(self.interfaces[idx].v6.retrans_ms) * 1_000_000;
        self.interfaces[idx].v6.vecinos.push(Vecino6 {
            ip: salto,
            mac: [0; 6],
            estado: estado_vecino::INCOMPLETO,
            proximo: ahora + retrans,
            intentos: 1,
            router: false,
            ultimo_uso: ahora,
            espera: alloc::vec![(paquete, origen)],
        });
        self.enviar_ns(idx, origen_ns, solicitado_de(&salto), &salto, None);
        Ok(())
    }

    /// Sabe algo de un vecino sin que lo hayan pedido (SLLA de un NS, de un RA o de una redirección):
    /// si no estaba se anota obsoleto y, si su dirección cambió, también.
    fn vecino_aprender(&mut self, idx: usize, ip: Ip6, mac: Mac, router: Option<bool>) {
        let ahora = monotonico();
        if es_multicast(&ip) || es_no_especificada(&ip) {
            return;
        }
        if let Some(pos) = self.interfaces[idx].v6.vecinos.iter().position(|n| n.ip == ip) {
            let n = &mut self.interfaces[idx].v6.vecinos[pos];
            if let Some(r) = router {
                n.router = r;
            }
            if n.estado == estado_vecino::INCOMPLETO {
                n.mac = mac;
                n.estado = estado_vecino::OBSOLETO;
                n.proximo = 0;
                self.vaciar_espera(idx, pos);
            } else if n.mac != mac {
                n.mac = mac;
                n.estado = estado_vecino::OBSOLETO;
                n.proximo = 0;
            }
            return;
        }
        if self.interfaces[idx].v6.vecinos.len() >= MAX_VECINOS6 {
            let quitar = self.interfaces[idx]
                .v6
                .vecinos
                .iter()
                .enumerate()
                .filter(|(_, n)| n.estado == estado_vecino::OBSOLETO)
                .min_by_key(|(_, n)| n.ultimo_uso)
                .map(|(k, _)| k);
            match quitar {
                Some(k) => {
                    self.interfaces[idx].v6.vecinos.remove(k);
                }
                None => return,
            }
        }
        self.interfaces[idx].v6.vecinos.push(Vecino6 {
            ip,
            mac,
            estado: estado_vecino::OBSOLETO,
            proximo: 0,
            intentos: 0,
            router: router.unwrap_or(false),
            ultimo_uso: ahora,
            espera: Vec::new(),
        });
    }

    /// Envía los paquetes que esperaban al vecino de la posición `pos`.
    fn vaciar_espera(&mut self, idx: usize, pos: usize) {
        let (mac_vecino, espera) = {
            let n = &mut self.interfaces[idx].v6.vecinos[pos];
            (n.mac, core::mem::take(&mut n.espera))
        };
        let mac = self.interfaces[idx].mac;
        for (p, _) in espera {
            let _ = self.enviar_trama(idx, red::trama::construir_ethernet(&mac_vecino, &mac, red::trama::tipo_ethernet::IPV6, &p));
        }
    }

    // --- Recibir ND ------------------------------------------------------------------------------------

    /// Llegó un mensaje de descubrimiento de vecinos o de routers.
    pub fn nd_recibido(&mut self, idx: usize, mac_origen: Mac, ip: &Ipv6<'_>, m: &Icmp6<'_>) {
        // RFC 4861 7.1: el límite de saltos es 255 (así no pudo cruzar un router) y el código es 0.
        if ip.limite != 255 || m.codigo != 0 {
            self.interfaces[idx].v6.cont.invalidos += 1;
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        match m.tipo {
            tipo_icmp6::SOLICITUD_VECINO => self.ns_recibido(idx, mac_origen, ip, m),
            tipo_icmp6::ANUNCIO_VECINO => self.na_recibido(idx, ip, m),
            tipo_icmp6::ANUNCIO_ROUTER => self.ra_recibido(idx, ip, m),
            tipo_icmp6::REDIRECCION => self.redireccion_recibida(idx, ip, m),
            _ => {}
        }
    }

    fn ns_recibido(&mut self, idx: usize, mac_origen: Mac, ip: &Ipv6<'_>, m: &Icmp6<'_>) {
        self.interfaces[idx].v6.cont.ns_rx += 1;
        // Resto de 4 bytes reservados, luego el objetivo y las opciones.
        let Some(objetivo) = objetivo_nd(m.carga) else { return };
        if es_multicast(&objetivo) {
            return;
        }
        let Ok(op) = leer_opciones_nd(&m.carga[16..]) else { return };
        let sin_origen = es_no_especificada(&ip.origen);
        if sin_origen && (!es_multicast(&ip.destino) || op.enlace_origen.is_some()) {
            return;
        }
        if es_multicast(&ip.destino) && ip.destino != solicitado_de(&objetivo) {
            return;
        }
        let Some(pos) = self.interfaces[idx].v6.buscar(&objetivo) else { return };
        let tentativa = self.interfaces[idx].v6.dirs[pos].estado == estado_direccion6::TENTATIVA;
        if tentativa {
            // Otro nodo prueba la misma dirección que nosotros: ninguno la puede usar.
            if sin_origen {
                self.dad_duplicada(idx, &objetivo);
            }
            return;
        }
        if sin_origen {
            self.enviar_na(idx, TODOS_NODOS, &objetivo, false, None);
            return;
        }
        // Con dirección de origen, la capa de enlace del que pregunta se aprende.
        let mac_vecino = op.enlace_origen;
        if let Some(mac) = mac_vecino {
            self.vecino_aprender(idx, ip.origen, mac, None);
        } else if es_multicast(&ip.destino) {
            return;
        }
        let destino_mac = mac_vecino.or_else(|| {
            self.interfaces[idx].v6.vecinos.iter().find(|n| n.ip == ip.origen && n.estado != estado_vecino::INCOMPLETO).map(|n| n.mac)
        });
        let destino_mac = destino_mac.unwrap_or(mac_origen);
        self.enviar_na(idx, ip.origen, &objetivo, true, Some(destino_mac));
    }

    fn na_recibido(&mut self, idx: usize, ip: &Ipv6<'_>, m: &Icmp6<'_>) {
        self.interfaces[idx].v6.cont.na_rx += 1;
        let Some(objetivo) = objetivo_nd(m.carga) else { return };
        if es_multicast(&objetivo) {
            return;
        }
        let flags = m.resto[0];
        let solicitado = flags & bandera_na::SOLICITADO != 0;
        let sobrescribir = flags & bandera_na::SOBRESCRIBIR != 0;
        let router = flags & bandera_na::ROUTER != 0;
        if es_multicast(&ip.destino) && solicitado {
            return;
        }
        let Ok(op) = leer_opciones_nd(&m.carga[16..]) else { return };
        // Un anuncio de una dirección nuestra en prueba: está repetida.
        if let Some(pos) = self.interfaces[idx].v6.buscar(&objetivo) {
            if self.interfaces[idx].v6.dirs[pos].estado == estado_direccion6::TENTATIVA {
                self.dad_duplicada(idx, &objetivo);
            }
            return;
        }
        let Some(pos) = self.interfaces[idx].v6.vecinos.iter().position(|n| n.ip == objetivo) else { return };
        let ahora = monotonico();
        let alcanzable = self.tiempo_alcanzable(idx);
        let n = &mut self.interfaces[idx].v6.vecinos[pos];
        if n.estado == estado_vecino::INCOMPLETO {
            let Some(mac) = op.enlace_destino else { return };
            n.mac = mac;
            n.router = router;
            if solicitado {
                n.estado = estado_vecino::ALCANZABLE;
                n.proximo = ahora + alcanzable;
            } else {
                n.estado = estado_vecino::OBSOLETO;
                n.proximo = 0;
            }
            n.intentos = 0;
            self.vaciar_espera(idx, pos);
            return;
        }
        let distinta = op.enlace_destino.is_some_and(|mac| mac != n.mac);
        if !sobrescribir && distinta {
            // Un anuncio sin «sobrescribir» que dice otra dirección: si era alcanzable, se vuelve dudosa.
            if n.estado == estado_vecino::ALCANZABLE {
                n.estado = estado_vecino::OBSOLETO;
                n.proximo = 0;
            }
            return;
        }
        if sobrescribir || !distinta {
            if let Some(mac) = op.enlace_destino {
                n.mac = mac;
            }
            if solicitado {
                n.estado = estado_vecino::ALCANZABLE;
                n.proximo = ahora + alcanzable;
                n.intentos = 0;
            } else if distinta {
                n.estado = estado_vecino::OBSOLETO;
                n.proximo = 0;
            }
        }
        n.router = router;
    }

    fn redireccion_recibida(&mut self, idx: usize, ip: &Ipv6<'_>, m: &Icmp6<'_>) {
        self.interfaces[idx].v6.cont.redirecciones_rx += 1;
        // Objetivo (16) y destino (16), luego las opciones.
        if m.carga.len() < 32 || !es_enlace_local(&ip.origen) {
            return;
        }
        let mut objetivo = [0u8; 16];
        let mut destino = [0u8; 16];
        objetivo.copy_from_slice(&m.carga[..16]);
        destino.copy_from_slice(&m.carga[16..32]);
        if es_multicast(&destino) {
            return;
        }
        // Solo vale la que viene del primer salto que se usa hoy para ese destino.
        let Ok((idx_ruta, salto)) = self.ruta6_para(&destino, self.interfaces[idx].id, 0) else { return };
        if idx_ruta != idx || salto != ip.origen {
            return;
        }
        let Ok(op) = leer_opciones_nd(&m.carga[32..]) else { return };
        let en_el_enlace = objetivo == destino;
        if !en_el_enlace && !es_enlace_local(&objetivo) {
            return;
        }
        if let Some(mac) = op.enlace_destino {
            self.vecino_aprender(idx, objetivo, mac, Some(!en_el_enlace));
        }
        let ahora = monotonico();
        let v = &mut self.interfaces[idx].v6;
        v.redirecciones.retain(|r| r.destino != destino);
        if v.redirecciones.len() >= MAX_REDIRECCIONES6 {
            v.redirecciones.remove(0);
        }
        v.redirecciones.push(Redireccion6 { destino, salto: objetivo, vence: ahora + crate::pila6::VIGENCIA_REDIRECCION });
    }

    fn ra_recibido(&mut self, idx: usize, ip: &Ipv6<'_>, m: &Icmp6<'_>) {
        if !es_enlace_local(&ip.origen) || m.carga.len() < 8 {
            self.interfaces[idx].v6.cont.invalidos += 1;
            return;
        }
        let Ok(op) = leer_opciones_nd(&m.carga[8..]) else {
            self.interfaces[idx].v6.cont.invalidos += 1;
            return;
        };
        let ahora = monotonico();
        let cur = m.resto[0];
        let flags = m.resto[1];
        let vida_router = u32::from(u16::from_be_bytes([m.resto[2], m.resto[3]]));
        let alcanzable = u32::from_be_bytes([m.carga[0], m.carga[1], m.carga[2], m.carga[3]]);
        let retrans = u32::from_be_bytes([m.carga[4], m.carga[5], m.carga[6], m.carga[7]]);
        let mtu_interfaz = usize::from(self.interfaces[idx].mtu);
        {
            let v = &mut self.interfaces[idx].v6;
            v.cont.ra_rx += 1;
            v.ra_visto = true;
            v.rs_proximo = 0;
            if cur != 0 {
                v.hop_limit = cur;
            }
            if alcanzable != 0 && alcanzable <= 3_600_000 {
                v.alcanzable_ms = alcanzable;
            }
            if retrans != 0 {
                v.retrans_ms = retrans.max(100);
            }
            v.administrada = flags & bandera_ra::ADMINISTRADA != 0;
            v.otra = flags & bandera_ra::OTRA != 0;
            // Router por defecto.
            let preferencia = preferencia_de((flags >> 3) & 3).unwrap_or(0);
            v.routers.retain(|r| r.ip != ip.origen);
            if vida_router > 0 && v.routers.len() < MAX_ROUTERS6 {
                v.routers.push(Router6 { ip: ip.origen, vence: vence_en(ahora, vida_router), preferencia, anunciado: true });
            }
            if let Some(mtu) = op.mtu {
                let mtu = mtu as usize;
                if mtu >= red::trama6::MTU_MINIMO6 && mtu <= mtu_interfaz {
                    v.mtu_enlace = mtu;
                }
            }
        }
        if let Some(mac) = op.enlace_origen {
            self.vecino_aprender(idx, ip.origen, mac, Some(true));
        }
        for p in &op.prefijos {
            if es_enlace_local(&p.prefijo) || es_multicast(&p.prefijo) || p.largo > 128 {
                continue;
            }
            if p.preferido_s > p.valido_s {
                // RFC 4862 5.5.3 c: un prefijo así está mal hecho.
                continue;
            }
            if p.en_enlace {
                let v = &mut self.interfaces[idx].v6;
                let red = aplicar_prefijo(&p.prefijo, u32::from(p.largo));
                v.prefijos.retain(|x| !(x.prefijo == red && x.largo == p.largo));
                if p.valido_s > 0 && v.prefijos.len() < MAX_PREFIJOS6 {
                    v.prefijos.push(Prefijo6 { prefijo: red, largo: p.largo, en_enlace: true, vence_valido: vence_en(ahora, p.valido_s) });
                }
            }
            if p.autonomo {
                self.slaac_prefijo(idx, p, ahora);
            }
        }
        for r in &op.rutas {
            let v = &mut self.interfaces[idx].v6;
            v.rutas.retain(|x| !(x.prefijo == r.prefijo && x.largo == r.largo && x.router == ip.origen));
            if r.vigencia_s > 0 && v.rutas.len() < MAX_RUTAS_RA6 {
                v.rutas.push(RutaAnunciada6 {
                    prefijo: r.prefijo,
                    largo: r.largo,
                    router: ip.origen,
                    preferencia: r.preferencia,
                    vence: vence_en(ahora, r.vigencia_s),
                });
            }
        }
        for (d, vigencia) in &op.rdnss {
            let v = &mut self.interfaces[idx].v6;
            v.rdnss.retain(|(x, _)| x != d);
            if *vigencia > 0 && v.rdnss.len() < MAX_RDNSS6 {
                v.rdnss.push((*d, vence_en(ahora, *vigencia)));
            }
        }
        for (nombre, vigencia) in &op.dnssl {
            let v = &mut self.interfaces[idx].v6;
            v.dnssl.retain(|(x, _)| x != nombre);
            if *vigencia > 0 && v.dnssl.len() < crate::pila6::MAX_DNSSL6 {
                v.dnssl.push((nombre.clone(), vence_en(ahora, *vigencia)));
            }
        }
        self.dhcp6_evaluar(idx);
        self.avisar_direcciones6(idx);
    }

    // --- SLAAC ---------------------------------------------------------------------------------------------

    /// Un prefijo con la bandera A: la dirección estable (y la temporal) de ese prefijo.
    fn slaac_prefijo(&mut self, idx: usize, p: &InfoPrefijo, ahora: i64) {
        // Solo prefijos de 64 bits: el identificador mide 64 (RFC 4862 5.5.3 d).
        if p.largo != 64 {
            return;
        }
        let prefijo = aplicar_prefijo(&p.prefijo, 64);
        let pos = self.interfaces[idx].v6.dirs.iter().position(|d| d.origen == origen_direccion6::SLAAC && d.prefijo == prefijo);
        match pos {
            Some(k) => {
                // Regla de las 2 horas (RFC 4862 5.5.3 e).
                let restante_s = quedan_s(self.interfaces[idx].v6.dirs[k].valida_hasta, ahora);
                let valida = if p.valido_s > DOS_HORAS_S || p.valido_s > restante_s {
                    Some(vence_en(ahora, p.valido_s))
                } else if restante_s <= DOS_HORAS_S {
                    None
                } else {
                    Some(vence_en(ahora, DOS_HORAS_S))
                };
                let preferida = vence_en(ahora, p.preferido_s);
                let (pref_hasta, val_hasta) = {
                    let d = &mut self.interfaces[idx].v6.dirs[k];
                    if let Some(v) = valida {
                        d.valida_hasta = v;
                    }
                    d.preferida_hasta = preferida;
                    if d.estado == estado_direccion6::DEPRECADA && preferida > ahora {
                        d.estado = estado_direccion6::PREFERIDA;
                    }
                    (d.preferida_hasta, d.valida_hasta)
                };
                // Las temporales de ese prefijo no viven más que la estable.
                for t in self.interfaces[idx].v6.dirs.iter_mut().filter(|d| d.origen == origen_direccion6::TEMPORAL && d.prefijo == prefijo) {
                    t.valida_hasta = t.valida_hasta.min(val_hasta);
                    t.preferida_hasta = t.preferida_hasta.min(pref_hasta);
                }
                if self.interfaces[idx].v6.privacidad {
                    let sin_temporal = !self
                        .interfaces[idx]
                        .v6
                        .dirs
                        .iter()
                        .any(|d| d.origen == origen_direccion6::TEMPORAL && d.prefijo == prefijo && d.preferida_hasta > ahora);
                    if sin_temporal && pref_hasta > ahora {
                        self.nueva_temporal(idx, prefijo, pref_hasta, val_hasta);
                    }
                }
            }
            None => {
                if p.valido_s == 0 {
                    return;
                }
                let iid = self.iid_opaco(idx, &prefijo, 0);
                let dir = con_iid(&prefijo, &iid);
                let (pref, val) = (vence_en(ahora, p.preferido_s), vence_en(ahora, p.valido_s));
                if self.agregar_dir6(idx, dir, 64, origen_direccion6::SLAAC, pref, val, prefijo, 0).is_ok() {
                    let texto = texto_ip6(&dir);
                    self.interfaces[idx].anotar(format!("IPv6: dirección SLAAC {}/64 (en prueba de duplicado)", texto));
                    if self.interfaces[idx].v6.privacidad {
                        self.nueva_temporal(idx, prefijo, pref, val);
                    }
                }
            }
        }
    }

    /// Una dirección temporal de privacidad para el prefijo, con vidas acotadas por las de la estable.
    fn nueva_temporal(&mut self, idx: usize, prefijo: Ip6, pref_estable: i64, val_estable: i64) {
        let ahora = monotonico();
        let desfase = self.tcp.azar.u32() % MAX_DESFASE_S;
        let pref_s = TEMP_PREFERIDA_S.saturating_sub(desfase);
        let valida = val_estable.min(vence_en(ahora, TEMP_VALIDA_S));
        let preferida = pref_estable.min(vence_en(ahora, pref_s));
        if preferida <= ahora {
            return;
        }
        for _ in 0..4 {
            let iid = self.iid_temporal();
            let dir = con_iid(&prefijo, &iid);
            if self.interfaces[idx].v6.buscar(&dir).is_some() {
                continue;
            }
            if self.agregar_dir6(idx, dir, 64, origen_direccion6::TEMPORAL, preferida, valida, prefijo, 0).is_ok() {
                let texto = texto_ip6(&dir);
                self.interfaces[idx].anotar(format!("IPv6: dirección temporal de privacidad {}/64", texto));
            }
            return;
        }
    }

    // --- DAD -------------------------------------------------------------------------------------------------

    /// La dirección `a` está repetida: se rehace, se declina, se quita o se apaga IPv6.
    pub fn dad_duplicada(&mut self, idx: usize, a: &Ip6) {
        let Some(pos) = self.interfaces[idx].v6.buscar(a) else { return };
        let (origen, contador, prefijo) = {
            let d = &self.interfaces[idx].v6.dirs[pos];
            (d.origen, d.contador_dad, d.prefijo)
        };
        let nombre = self.interfaces[idx].nombre.clone();
        self.interfaces[idx].v6.cont.duplicadas += 1;
        let texto = texto_ip6(a);
        self.interfaces[idx].anotar(format!("IPv6: la dirección {} ya la tiene otro nodo de la red ({})", texto, nombre));
        biblioteca::eprintln!("red: {}: IPv6: la dirección {} ya la tiene otro nodo de la red", nombre, texto);
        match origen {
            origen_direccion6::ENLACE_LOCAL | origen_direccion6::SLAAC => {
                self.quitar_dir6(idx, pos);
                if contador + 1 >= REINTENTOS_DAD {
                    if origen == origen_direccion6::ENLACE_LOCAL {
                        let v = &mut self.interfaces[idx].v6;
                        v.activo = false;
                        v.enlace_local_repetida = true;
                        v.dirs.clear();
                        self.interfaces[idx].anotar(format!(
                            "IPv6: la dirección de enlace local salió repetida {} veces; IPv6 queda apagado en esta interfaz hasta que vuelva el enlace",
                            REINTENTOS_DAD
                        ));
                        self.sincronizar_grupos(idx);
                    }
                    return;
                }
                if origen == origen_direccion6::ENLACE_LOCAL {
                    self.crear_enlace_local(idx, contador + 1);
                } else {
                    // Otro identificador para el mismo prefijo, con los tiempos de siempre.
                    let ahora = monotonico();
                    let iid = self.iid_opaco(idx, &prefijo, contador + 1);
                    let dir = con_iid(&prefijo, &iid);
                    let (pref, val) = (ahora + 3600 * SEGUNDO, ahora + 7200 * SEGUNDO);
                    let _ = self.agregar_dir6(idx, dir, 64, origen_direccion6::SLAAC, pref, val, prefijo, contador + 1);
                }
            }
            origen_direccion6::TEMPORAL => {
                let (pref, val) = {
                    let d = &self.interfaces[idx].v6.dirs[pos];
                    (d.preferida_hasta, d.valida_hasta)
                };
                self.quitar_dir6(idx, pos);
                if contador + 1 < REINTENTOS_DAD {
                    self.nueva_temporal(idx, prefijo, pref, val);
                }
            }
            origen_direccion6::DHCP6 => {
                self.dhcp6_declinar(idx, *a);
                if let Some(p) = self.interfaces[idx].v6.buscar(a) {
                    self.quitar_dir6(idx, p);
                }
            }
            _ => self.quitar_dir6(idx, pos),
        }
    }

    /// La dirección de la posición `pos` pasó la prueba: ya se puede usar.
    fn dad_superada(&mut self, idx: usize, pos: usize, ahora: i64) {
        let (dir, origen) = {
            let d = &mut self.interfaces[idx].v6.dirs[pos];
            d.dad_proximo = 0;
            d.estado = if d.preferida_hasta <= ahora { estado_direccion6::DEPRECADA } else { estado_direccion6::PREFERIDA };
            (d.dir, d.origen)
        };
        let texto = texto_ip6(&dir);
        self.interfaces[idx].anotar(format!("IPv6: la dirección {} pasó la prueba de duplicado y ya se usa", texto));
        if origen == origen_direccion6::ENLACE_LOCAL && !self.interfaces[idx].v6.ra_visto && self.interfaces[idx].v6.rs_proximo == 0 {
            let retardo = self.azar_hasta(SEGUNDO);
            let v = &mut self.interfaces[idx].v6;
            v.rs_enviados = 0;
            v.rs_proximo = ahora + retardo;
        }
        // Se anuncia la dirección a quien la tenga en caché (RFC 4861 7.2.6).
        self.enviar_na_no_solicitado(idx, dir);
        self.avisar_direcciones6(idx);
        self.dhcp6_evaluar(idx);
    }

    fn enviar_na_no_solicitado(&mut self, idx: usize, dir: Ip6) {
        self.enviar_na(idx, TODOS_NODOS, &dir, false, None);
    }

    // --- MLD -----------------------------------------------------------------------------------------------------

    /// Manda un mensaje MLD: salto a salto con alerta de router, límite de saltos 1.
    fn enviar_mld(&mut self, idx: usize, destino: Ip6, tipo: u8, resto: [u8; 4], cuerpo: &[u8]) {
        let origen = self.interfaces[idx].v6.enlace_local().unwrap_or(NO_ESPECIFICADA);
        let msg = construir_icmp6(&origen, &destino, tipo, 0, resto, cuerpo);
        let mut carga = Vec::with_capacity(SALTO_ALERTA_ROUTER.len() + msg.len());
        carga.extend_from_slice(&SALTO_ALERTA_ROUTER);
        carga.extend_from_slice(&msg);
        let paquete = construir_ipv6(&origen, &destino, proto6::SALTO_A_SALTO, 1, 0, 0, &carga);
        self.interfaces[idx].v6.cont.mld_tx += 1;
        let _ = self.enviar_directo6(idx, &mac_de_grupo(&destino), &paquete);
    }

    /// Los grupos que se informan: todos menos `ff02::1`.
    fn grupos_a_informar(&self, idx: usize) -> Vec<Ip6> {
        self.interfaces[idx].v6.grupos.iter().copied().filter(|g| *g != TODOS_NODOS).collect()
    }

    /// Informa el estado actual de `grupos` (un informe MLDv2, o uno MLDv1 por grupo).
    fn informar_grupos(&mut self, idx: usize, grupos: &[Ip6], ahora: i64) {
        if grupos.is_empty() {
            return;
        }
        if self.interfaces[idx].v6.mld.v1_hasta > ahora {
            for g in grupos {
                self.enviar_mld(idx, *g, tipo_icmp6::ESCUCHA_INFORME_V1, [0; 4], &g.to_vec());
            }
            return;
        }
        // Los informes caben en una trama: se parten en tandas.
        for tanda in grupos.chunks((MAX_ERROR_ICMP6 - 48) / 20) {
            let regs: Vec<(u8, Ip6)> = tanda.iter().map(|g| (registro_mld::ES_EXCLUYE, *g)).collect();
            let (resto, cuerpo) = construir_informe_mld2(&regs);
            self.enviar_mld(idx, red::trama6::MLD_ROUTERS, tipo_icmp6::ESCUCHA_INFORME_V2, resto, &cuerpo);
        }
    }

    /// Llegó una consulta MLD del router.
    pub fn mld_consulta(&mut self, idx: usize, ip: &Ipv6<'_>, m: &Icmp6<'_>, _original: &[u8]) {
        // RFC 3810 6.2: de un enlace local y con límite de saltos 1.
        if !es_enlace_local(&ip.origen) || ip.limite != 1 {
            self.interfaces[idx].v6.cont.invalidos += 1;
            return;
        }
        let Ok(c) = leer_consulta_mld(m) else {
            self.interfaces[idx].v6.cont.invalidos += 1;
            return;
        };
        self.interfaces[idx].v6.cont.mld_consultas += 1;
        let ahora = monotonico();
        if c.version == 1 {
            self.interfaces[idx].v6.mld.v1_hasta = ahora + VIGENCIA_MLD_V1;
        }
        let max_ns = i64::from(c.respuesta_max_ms.max(1)) * 1_000_000;
        let retardo = self.azar_hasta(max_ns);
        let cuando = ahora + retardo;
        let m = &mut self.interfaces[idx].v6.mld;
        if es_no_especificada(&c.grupo) {
            if m.general_en == 0 || cuando < m.general_en {
                m.general_en = cuando;
            }
        } else if self.interfaces[idx].v6.en_grupo(&c.grupo) && c.grupo != TODOS_NODOS {
            let m = &mut self.interfaces[idx].v6.mld;
            match m.pendientes.iter_mut().find(|(g, _)| *g == c.grupo) {
                Some((_, t)) => *t = (*t).min(cuando),
                None => m.pendientes.push((c.grupo, cuando)),
            }
        }
    }

    fn mld_tareas(&mut self, idx: usize, ahora: i64) {
        // Consulta general: un informe con todos los grupos.
        if self.interfaces[idx].v6.mld.general_en != 0 && ahora >= self.interfaces[idx].v6.mld.general_en {
            self.interfaces[idx].v6.mld.general_en = 0;
            let grupos = self.grupos_a_informar(idx);
            self.informar_grupos(idx, &grupos, ahora);
        }
        // Consultas de un grupo.
        let vencidas: Vec<Ip6> = self.interfaces[idx].v6.mld.pendientes.iter().filter(|(_, t)| ahora >= *t).map(|(g, _)| *g).collect();
        if !vencidas.is_empty() {
            self.interfaces[idx].v6.mld.pendientes.retain(|(_, t)| ahora < *t);
            self.informar_grupos(idx, &vencidas, ahora);
        }
        // Cambios de pertenencia.
        let toca: Vec<usize> = self.interfaces[idx].v6.mld.cambios.iter().enumerate().filter(|(_, c)| ahora >= c.proximo).map(|(k, _)| k).collect();
        for k in toca {
            let c = self.interfaces[idx].v6.mld.cambios[k].clone();
            if self.interfaces[idx].enlace.arriba {
                if self.interfaces[idx].v6.mld.v1_hasta > ahora {
                    if c.entra {
                        self.enviar_mld(idx, c.grupo, tipo_icmp6::ESCUCHA_INFORME_V1, [0; 4], &c.grupo.to_vec());
                    } else {
                        self.enviar_mld(idx, red::trama6::TODOS_ROUTERS, tipo_icmp6::ESCUCHA_FIN_V1, [0; 4], &c.grupo.to_vec());
                    }
                } else {
                    let tipo = if c.entra { registro_mld::A_EXCLUYE } else { registro_mld::A_INCLUYE };
                    let (resto, cuerpo) = construir_informe_mld2(&[(tipo, c.grupo)]);
                    self.enviar_mld(idx, MLD_ROUTERS, tipo_icmp6::ESCUCHA_INFORME_V2, resto, &cuerpo);
                }
            }
            let cambio = &mut self.interfaces[idx].v6.mld.cambios[k];
            cambio.restantes = cambio.restantes.saturating_sub(1);
            cambio.proximo = ahora + INTERVALO_MLD;
        }
        self.interfaces[idx].v6.mld.cambios.retain(|c| c.restantes > 0);
    }

    // --- Tiempo ---------------------------------------------------------------------------------------------------

    /// El instante más próximo en que IPv6 tiene algo que hacer.
    pub fn proximo_plazo6(&self) -> i64 {
        let mut m = i64::MAX;
        for i in &self.interfaces {
            let v = &i.v6;
            if (!v.activo && v.dirs.is_empty() && v.liberaciones.is_empty()) || !i.enlace.arriba || matches!(i.medio, Medio::Bucle) {
                continue;
            }
            if v.rs_proximo != 0 {
                m = m.min(v.rs_proximo);
            }
            for d in &v.dirs {
                if d.dad_proximo != 0 {
                    m = m.min(d.dad_proximo);
                }
                if d.estado != estado_direccion6::TENTATIVA {
                    if d.preferida_hasta != i64::MAX && d.estado == estado_direccion6::PREFERIDA {
                        m = m.min(d.preferida_hasta);
                    }
                    if d.valida_hasta != i64::MAX {
                        m = m.min(d.valida_hasta);
                    }
                }
                if d.origen == origen_direccion6::TEMPORAL && !d.sucesora && d.regenerar_en != 0 {
                    m = m.min(d.regenerar_en);
                }
            }
            for n in &v.vecinos {
                if n.proximo != 0 {
                    m = m.min(n.proximo);
                }
            }
            for r in &v.routers {
                if r.vence != i64::MAX {
                    m = m.min(r.vence);
                }
            }
            for p in &v.prefijos {
                if p.vence_valido != i64::MAX {
                    m = m.min(p.vence_valido);
                }
            }
            m = m.min(v.mld.proximo());
            if let Some(t) = v.dhcp.proximo_plazo() {
                m = m.min(t);
            }
            for l in &v.liberaciones {
                m = m.min(l.proximo);
            }
        }
        m
    }

    /// Todo lo que ya venció: DAD, solicitudes de router, vecinos, vidas de direcciones y de anuncios, MLD y DHCPv6.
    pub fn tareas6(&mut self, ahora: i64) {
        for idx in 0..self.interfaces.len() {
            if matches!(self.interfaces[idx].medio, Medio::Bucle) {
                continue;
            }
            if !self.interfaces[idx].v6.activo && self.interfaces[idx].v6.dirs.is_empty() && self.interfaces[idx].v6.liberaciones.is_empty() {
                continue;
            }
            if !self.interfaces[idx].enlace.arriba {
                continue;
            }
            self.tareas6_interfaz(idx, ahora);
        }
        self.vencidos6();
    }

    fn tareas6_interfaz(&mut self, idx: usize, ahora: i64) {
        // DAD.
        let mut k = 0;
        while k < self.interfaces[idx].v6.dirs.len() {
            let (estado, proximo, enviadas, dir) = {
                let d = &self.interfaces[idx].v6.dirs[k];
                (d.estado, d.dad_proximo, d.dad_enviadas, d.dir)
            };
            if estado == estado_direccion6::TENTATIVA && proximo != 0 && ahora >= proximo {
                if enviadas >= SONDAS_DAD {
                    self.dad_superada(idx, k, ahora);
                } else {
                    let retrans = i64::from(self.interfaces[idx].v6.retrans_ms) * 1_000_000;
                    {
                        let d = &mut self.interfaces[idx].v6.dirs[k];
                        d.dad_enviadas += 1;
                        d.dad_proximo = ahora + retrans;
                    }
                    self.enviar_ns(idx, NO_ESPECIFICADA, solicitado_de(&dir), &dir, None);
                }
            }
            k += 1;
        }
        // Vidas de las direcciones: deprecar y quitar; las temporales traen sucesora.
        let mut k = 0;
        while k < self.interfaces[idx].v6.dirs.len() {
            let (estado, pref, val, origen, sucesora, regenerar, prefijo) = {
                let d = &self.interfaces[idx].v6.dirs[k];
                (d.estado, d.preferida_hasta, d.valida_hasta, d.origen, d.sucesora, d.regenerar_en, d.prefijo)
            };
            if estado != estado_direccion6::TENTATIVA && ahora >= val {
                self.quitar_dir6(idx, k);
                continue;
            }
            if estado == estado_direccion6::PREFERIDA && ahora >= pref {
                self.interfaces[idx].v6.dirs[k].estado = estado_direccion6::DEPRECADA;
                let texto = texto_ip6(&self.interfaces[idx].v6.dirs[k].dir);
                self.interfaces[idx].anotar(format!("IPv6: la dirección {} quedó deprecada", texto));
            }
            if origen == origen_direccion6::TEMPORAL && !sucesora && regenerar != 0 && ahora >= regenerar {
                self.interfaces[idx].v6.dirs[k].sucesora = true;
                if self.interfaces[idx].v6.privacidad {
                    if let Some(e) = self.interfaces[idx].v6.dirs.iter().find(|d| d.origen == origen_direccion6::SLAAC && d.prefijo == prefijo) {
                        let (p, v) = (e.preferida_hasta, e.valida_hasta);
                        self.nueva_temporal(idx, prefijo, p, v);
                    }
                }
            }
            k += 1;
        }
        // Anuncios de router: sus vidas.
        {
            let v = &mut self.interfaces[idx].v6;
            let antes = v.routers.len();
            v.routers.retain(|r| r.vence > ahora);
            v.prefijos.retain(|p| p.vence_valido > ahora);
            v.rutas.retain(|r| r.vence > ahora);
            v.redirecciones.retain(|r| r.vence > ahora);
            v.rdnss.retain(|(_, h)| *h > ahora);
            v.dnssl.retain(|(_, h)| *h > ahora);
            if antes > 0 && v.routers.is_empty() && v.rs_proximo == 0 {
                // Se acabó el último router: se piden anuncios otra vez.
                v.ra_visto = false;
                v.rs_enviados = 0;
                v.rs_proximo = ahora + SEGUNDO;
            }
        }
        // Solicitudes de router.
        let v = &self.interfaces[idx].v6;
        if v.rs_proximo != 0 && ahora >= v.rs_proximo {
            if v.rs_enviados >= SOLICITUDES_ROUTER || v.enlace_local().is_none() && v.rs_enviados > 0 {
                self.interfaces[idx].v6.rs_proximo = 0;
                if !self.interfaces[idx].v6.ra_visto {
                    self.interfaces[idx].anotar(format!("IPv6: ningún router contestó a {} solicitudes", SOLICITUDES_ROUTER));
                }
            } else {
                self.interfaces[idx].v6.rs_enviados += 1;
                self.interfaces[idx].v6.rs_proximo = ahora + INTERVALO_SOLICITUD_ROUTER;
                self.enviar_rs(idx);
            }
        }
        self.tareas_vecinos(idx, ahora);
        self.mld_tareas(idx, ahora);
        self.dhcp6_tareas(idx, ahora);
    }

    /// Los temporizadores de la caché de vecinos.
    fn tareas_vecinos(&mut self, idx: usize, ahora: i64) {
        let retrans = i64::from(self.interfaces[idx].v6.retrans_ms) * 1_000_000;
        let mut k = 0;
        while k < self.interfaces[idx].v6.vecinos.len() {
            let (estado, proximo, intentos, ip) = {
                let n = &self.interfaces[idx].v6.vecinos[k];
                (n.estado, n.proximo, n.intentos, n.ip)
            };
            if proximo == 0 || ahora < proximo {
                k += 1;
                continue;
            }
            match estado {
                estado_vecino::INCOMPLETO => {
                    if intentos >= SOLICITUDES_VECINO {
                        let n = self.interfaces[idx].v6.vecinos.remove(k);
                        for (p, o) in n.espera {
                            self.fallar_origen(o, red::protocolo::motivo::ARP_SIN_RESPUESTA, &p);
                        }
                        continue;
                    }
                    let origen = self.interfaces[idx].v6.enlace_local();
                    {
                        let n = &mut self.interfaces[idx].v6.vecinos[k];
                        n.intentos += 1;
                        n.proximo = ahora + retrans;
                    }
                    if let Some(o) = origen {
                        self.enviar_ns(idx, o, solicitado_de(&ip), &ip, None);
                    }
                }
                estado_vecino::ALCANZABLE => {
                    let n = &mut self.interfaces[idx].v6.vecinos[k];
                    n.estado = estado_vecino::OBSOLETO;
                    n.proximo = 0;
                }
                estado_vecino::RETARDO => {
                    let (mac, origen) = {
                        let n = &mut self.interfaces[idx].v6.vecinos[k];
                        n.estado = estado_vecino::SONDEO;
                        n.intentos = 1;
                        n.proximo = ahora + retrans;
                        (n.mac, ())
                    };
                    let _ = origen;
                    if let Some(o) = self.interfaces[idx].v6.enlace_local() {
                        self.enviar_ns(idx, o, ip, &ip, Some(mac));
                    }
                }
                estado_vecino::SONDEO => {
                    if intentos >= SOLICITUDES_VECINO {
                        self.interfaces[idx].v6.vecinos.remove(k);
                        continue;
                    }
                    let mac = {
                        let n = &mut self.interfaces[idx].v6.vecinos[k];
                        n.intentos += 1;
                        n.proximo = ahora + retrans;
                        n.mac
                    };
                    if let Some(o) = self.interfaces[idx].v6.enlace_local() {
                        self.enviar_ns(idx, o, ip, &ip, Some(mac));
                    }
                }
                _ => self.interfaces[idx].v6.vecinos[k].proximo = 0,
            }
            k += 1;
        }
    }
}
