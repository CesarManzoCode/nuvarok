//! Enviar en 7000 a 9000: la orden lleva la clave, los reintentos y la prioridad
//! frente al Bluetooth, y los números de secuencia los pone este módulo.

use alloc::format;

use biblioteca::tiempo::monotonico;
use controlador::familias::wifi::{Acceso, Banda, Enviada, Envio, ErrorTx, EstadoEstacion, Formato};
use intel_wifi::tasas::del_chip;
use intel_wifi::{Arma, Paq, Rasguno, Salida, en8, en16, en32};

use super::claves::Llave;
use crate::chip::{Chip, TID_GESTION, cerrar};
use crate::envio::{Cabeza, acceso_de};

/// Banderas de la orden.
mod bandera {
    pub const PROTEGE: u32 = 1 << 0;
    pub const ACUSE: u32 = 1 << 3;
    /// Las tasas salen de la tabla de la estación.
    pub const DE_TABLA: u32 = 1 << 4;
    pub const PIDE_ACUSE: u32 = 1 << 6;
    pub const PRIORIDAD: u32 = 11;
    pub const NUMERA: u32 = 1 << 13;
    pub const PARTIDA: u32 = 1 << 14;
    pub const HORA: u32 = 1 << 16;
    pub const RELLENO: u32 = 1 << 20;
}

const RELLENAR: u32 = 1 << 13;
const AMSDU: u32 = 1 << 14;
const CIFRA_CCM: u8 = 2;
const CIFRA_GCM_DEL_CHIP: u8 = 5 | 0x10;
const LARGO_ORDEN: usize = 56;
/// La cabecera de orden que va delante.
const LARGO_CABECERA: usize = 4;
/// Reintentos del RTS, de los datos y de una respuesta de sonda.
const RTS: u8 = 60;
const DATOS: u8 = 15;
const SONDA: u8 = 3;

impl Chip {
    pub fn enviar_viejo(&mut self, e: &Envio<'_>, c: Cabeza) -> Result<(), ErrorTx> {
        let (cola, estacion) = self.elegir_cola(e, c)?;
        if self.t.lugares(cola) == 0 {
            self.llenas |= 1 << e.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let i = self.inter(e.interfaz).map_err(|_| ErrorTx::Desconocida)?;
        let n = self.interfaces[i].enlaces.iter().position(|l| e.enlace.map_or(l.activo, |id| l.datos.id == id)).ok_or(ErrorTx::Desconocida)?;
        let l = &self.interfaces[i].enlaces[n];
        let interna = |x: &Option<crate::chip::Interna>| x.filter(|x| x.cola == Some(cola)).map(|x| x.sta);
        let sta = match estacion {
            Some(k) => self.estaciones[k].fw.first().map(|f| f.1),
            None => interna(&l.grupo).or(interna(&l.difusion)).or(interna(&l.monitor)),
        }
        .ok_or(ErrorTx::Desconocida)?;
        let grupo = en8(e.datos, 4) & 1 != 0;
        let banda = self.canal_de(i, n).map_or(Banda::G5, |c| c.banda);
        // La de grupo de un punto va con su clave; la de una estación, con la suya.
        let llave = match e.clave {
            None => None,
            Some(cual) => Some(self.llave_para(i, n, e.estacion.and_then(|id| self.esta(id).ok()), cual).ok_or(ErrorTx::NoSoportado)?),
        };

        let respuesta = c.gestion() && c.subtipo() == 5;
        let pide_acuse = c.control & 0xfc == 0x84;
        let partida = c.control & 0x400 != 0;
        let con_qos = c.datos() && c.tid.is_some();
        let tid = match c.tid {
            Some(t) if c.datos() => t,
            _ if pide_acuse => (en16(e.datos, 16) >> 12) as u8,
            _ if c.datos() => 0,
            _ => TID_GESTION as u8,
        };
        let mut banderas = 0;
        if !e.sin_acuse && !grupo || respuesta && !grupo {
            banderas |= bandera::ACUSE;
        }
        if pide_acuse {
            banderas |= bandera::ACUSE | bandera::PIDE_ACUSE;
        } else if !con_qos {
            banderas |= bandera::NUMERA;
        }
        if respuesta {
            banderas |= bandera::HORA;
        }
        if partida {
            banderas |= bandera::PARTIDA;
        }
        let largo = e.datos.len();
        if c.datos() && !grupo && (e.tasas.first().is_some_and(|t| t.rts) || self.rts.is_some_and(|r| largo + 4 > usize::from(r))) {
            banderas |= bandera::PROTEGE;
        }
        banderas |= u32::from(self.prioridad(banda, c, grupo, tid)) << bandera::PRIORIDAD;
        if (LARGO_CABECERA + LARGO_ORDEN + c.largo) % 4 != 0 && !c.amsdu {
            banderas |= bandera::RELLENO;
        }
        let autorizada = estacion.is_some_and(|k| self.estaciones[k].estado == EstadoEstacion::Autorizada && self.estaciones[k].escala.is_some());
        let tasa = if c.datos() && autorizada && e.tasas.is_empty() {
            banderas |= bandera::DE_TABLA;
            0
        } else {
            self.tasa_de(e)
        };

        let iv = if llave.is_some() { 8 } else { 0 };
        let mut ayuda = (((c.largo + iv) / 2) as u32) << 8;
        if c.amsdu {
            ayuda |= AMSDU;
        } else if c.largo % 4 != 0 {
            ayuda |= RELLENAR;
        }
        let (cifra, clave) = match &llave {
            None => (0, [0; 16]),
            Some(Llave::EnLaTrama(k)) => (CIFRA_CCM, *k),
            Some(Llave::DelChip(lugar)) => {
                let mut k = [0; 16];
                k[0] = *lugar;
                (CIFRA_GCM_DEL_CHIP, k)
            }
        };
        // Cuánto espera despierto el chip lo que venga después.
        let espera = match c.subtipo() {
            0 | 2 if c.gestion() => 3,
            13 if c.gestion() => 0,
            _ if c.gestion() => 2,
            _ if c.datos() && !autorizada => 2,
            _ => 0,
        };
        let (rts, datos) = if respuesta { (SONDA, SONDA) } else if pide_acuse { (RTS, RTS) } else { (RTS, DATOS) };
        let mut a = Arma::nueva();
        a.h(largo as u16).h(ayuda as u16).w(banderas).w(0).w(tasa).b(sta).b(cifra).b(0).b(0).bytes(&clave);
        // Sin caducidad; la dirección del rasguño la escribe el transporte.
        a.w(0).w(0xffff_ffff).w(0).b(0).b(rts).b(datos).b(tid).h(espera).h(0);

        // La secuencia va en la cabecera, que se copia para escribirla.
        let mut cabecera = [0u8; 40];
        let Some(copia) = cabecera.get_mut(..c.largo) else { return Err(ErrorTx::Medida) };
        copia.copy_from_slice(&e.datos[..c.largo]);
        let numerada = estacion.filter(|_| c.datos() && !c.nula()).map(|k| (k, usize::from(tid.min(7))));
        if con_qos && let Some(donde) = copia.get_mut(22..24) {
            let secuencia = numerada.map_or(0, |(k, t)| self.estaciones[k].secuencias[t]);
            donde.copy_from_slice(&(secuencia << 4 | en16(e.datos, 22) & 0xf).to_le_bytes());
        }
        if e.a_dormida
            && let Some(k) = estacion
            && let Err(f) = self.dejar_salir(k, usize::from(tid), e.fin_de_servicio)
        {
            self.diario.avisar(format!("contestar a la estación dormida {}: {}", self.estaciones[k].e.id, f));
            return Err(ErrorTx::Desconocida);
        }
        let s = Salida {
            cola,
            orden: &a.0,
            cabecera: &cabecera[..c.largo],
            datos: &e.datos[c.largo..],
            // Con el FCS, el delimitador y lo que agrega el cifrado.
            en_el_aire: largo + 8 + if matches!(llave, Some(Llave::EnLaTrama(_))) { 8 } else { 0 },
            estacion: sta,
            rasguno: Some(Rasguno { puntero: 44, campo: 8 }),
            amsdu: c.amsdu,
            ficha: cerrar(e.marca, e.estacion, e.acceso as u8),
        };
        let r = self.mandar(&s, e);
        a.0.fill(0);
        core::hint::black_box(&a.0);
        r?;
        if let Some((k, t)) = numerada.filter(|_| !partida) {
            let q = &mut self.estaciones[k].secuencias[t];
            *q = q.wrapping_add(1) & 0xfff;
        }
        Ok(())
    }

    /// Cuánto se impone una trama al Bluetooth, que solo estorba en 2.4 GHz.
    fn prioridad(&self, banda: Banda, c: Cabeza, grupo: bool, tid: u8) -> u8 {
        if banda != Banda::G2 {
            return 0;
        }
        let fina = self.u.capa(67);
        if c.datos() && c.tid.is_some() {
            return match (acceso_de(usize::from(tid.min(7))), fina) {
                (Acceso::Normal, true) => 1,
                (Acceso::Video2, true) => 2,
                (Acceso::Video2, false) | (Acceso::Voz, _) => 3,
                _ => 0,
            };
        }
        match c {
            _ if c.datos() => if grupo { 3 } else { 0 },
            _ if c.gestion() && c.subtipo() == 10 => 0,
            _ => 3,
        }
    }

    // --- Lo que ya salió -------------------------------------------------------------------

    /// `TX_RESP`: una trama sola, o cómo le fue a cada una de una agregación, de la
    /// que se espera después el acuse por bloque.
    pub fn aviso_envio_viejo(&mut self, p: &Paq) {
        let d = &p.datos;
        let n = usize::from(en8(d, 0));
        if n == 0 || d.len() < 40 + 4 * n {
            return self.diario.anotar(format!("aviso de envío raro: {} bytes, {} tramas", d.len(), n));
        }
        let quien = en8(d, 33);
        let (tid, sta) = (quien & 0xf, quien >> 4);
        let tasa = del_chip(en32(d, 4), self.escrita);
        if n > 1 {
            if let Some(k) = self.de_fw(sta) {
                self.estaciones[k].m.tasa_tx = tasa;
            }
            return;
        }
        let (reintentos, info, control) = (en8(d, 3), en8(d, 32), en16(d, 34));
        let estado = en16(d, 36) & 0xff;
        let hasta = en32(d, 40) & 0xfff;
        let bien = matches!(estado, 1 | 2);
        let dormia = estado == 0x88;
        let vaciada = matches!(estado, 0x85 | 0x8e);
        let cola = p.cola();
        let fichas = self.t.reclamar(cola, hasta);
        self.terminadas(cola, fichas, |antes| Enviada {
            acusada: bien || antes > 0,
            dormia: dormia && antes == 0,
            tasa,
            intentos: reintentos.saturating_add(1),
            acusadas: u16::from(bien || antes > 0),
            ..Enviada::default()
        });
        let (gestion, datos, con_qos) = (control & 0xc == 0, control & 0xc == 8, control & 0x8c == 0x88);
        if !bien && gestion {
            self.alternar();
        }
        if vaciada {
            return;
        }
        self.contar_envio(sta, 1, u16::from(bien), u32::from(reintentos), tasa.filter(|_| datos));
        let Some(k) = self.de_fw(sta) else { return };
        if datos && !dormia {
            if self.es_de_ahora(sta, info)
                && let Some(x) = &mut self.estaciones[k].escala
            {
                x.anotar(reintentos, bien);
            }
            self.decidir_tasa(k, monotonico());
        }
        // Una que se perdió deja un hueco en la ventana del otro lado: se le dice que
        // no la espere.
        if !bien && !dormia && con_qos && self.estaciones[k].agrega.get(usize::from(tid)).is_some_and(|a| a.is_some()) {
            self.mover_ventana(k, tid, hasta as u16);
        }
    }

    /// Manda un `BlockAckReq` que corre la ventana de quien recibe.
    fn mover_ventana(&mut self, k: usize, tid: u8, hasta: u16) {
        let s = &self.estaciones[k].e;
        let (id, interfaz, mac) = (s.id, s.interfaz, s.mac);
        let enlace = self.estaciones[k].fw.first().map(|f| f.0);
        let Ok(i) = self.inter(interfaz) else { return };
        let mut t = [0u8; 20];
        t[0] = 0x84;
        t[4..10].copy_from_slice(&mac);
        t[10..16].copy_from_slice(&self.interfaces[i].i.mac);
        t[16..18].copy_from_slice(&(u16::from(tid) << 12 | 4).to_le_bytes());
        t[18..20].copy_from_slice(&((hasta & 0xfff) << 4).to_le_bytes());
        let e = Envio { enlace, estacion: Some(id), acceso: Acceso::Voz, ..Envio::nuevo(&t, Formato::Dot11, interfaz) };
        if let Some(c) = Cabeza::de(&t)
            && let Err(f) = self.enviar_viejo(&e, c)
        {
            self.diario.anotar(format!("pedir el acuse de la estación {}: {:?}", id, f));
        }
    }

    /// `BA_NOTIF`: el acuse de una agregación.
    pub fn aviso_lote_viejo(&mut self, p: &Paq) {
        let d = &p.datos;
        if d.len() < 28 {
            return self.diario.anotar(format!("acuse por bloque de {} bytes", d.len()));
        }
        let (sta, cola, hasta) = (en8(d, 8), usize::from(en16(d, 20)), u32::from(en16(d, 22)) & 0xfff);
        let (enviadas, acusadas) = (u16::from(en8(d, 24)), u16::from(en8(d, 25)));
        let k = self.de_fw(sta);
        let tasa = k.and_then(|k| self.estaciones[k].m.tasa_tx);
        let fichas = self.t.reclamar(cola, hasta);
        self.terminadas(cola, fichas, |_| Enviada { acusada: true, tasa, intentos: 1, acusadas: 1, ..Enviada::default() });
        self.contar_envio(sta, enviadas, acusadas.min(enviadas), 0, None);
        if let Some(k) = k {
            if let Some(x) = &mut self.estaciones[k].escala {
                x.anotar_lote(enviadas, acusadas);
            }
            self.decidir_tasa(k, monotonico());
        }
    }
}
