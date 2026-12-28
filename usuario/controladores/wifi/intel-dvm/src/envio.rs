//! Enviar: a qué cola va cada trama, con qué orden, y qué dice el firmware de las
//! que salieron. La orden lleva la clave y los reintentos, y los números de
//! secuencia de lo que tiene QoS los pone este módulo.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{Acceso, Banda, Enviada, Envio, ErrorTx, EstadoEstacion, Evento, Formato, Modo, TASAS_LEGADAS, Tasa};
use intel_wifi::tasas::{Escrita, al_chip, del_chip};
use intel_wifi::{Arma, Ficha, Paq, Rasguno, Salida, en8, en16, en32};

use crate::chip::{Chip, PAN, SIN_TID, abrir, cerrar};
use crate::estaciones::{COLA_GRUPO, COLAS, DIFUSION};

/// Banderas de `TX_CMD`.
pub mod bandera {
    pub const PROTEGE: u32 = 1 << 0;
    pub const ACUSE: u32 = 1 << 3;
    /// Las tasas salen de la tabla de la estación.
    pub const DE_TABLA: u32 = 1 << 4;
    pub const PIDE_ACUSE: u32 = 1 << 6;
    /// Sale aunque el Bluetooth esté usando el aire.
    pub const SIN_CEDER: u32 = 1 << 12;
    pub const NUMERA: u32 = 1 << 13;
    pub const PARTIDA: u32 = 1 << 14;
    pub const HORA: u32 = 1 << 16;
    pub const RELLENO: u32 = 1 << 20;
    pub const CCMP_EN_LOTE: u32 = 1 << 22;
}

const CIFRA_CCM: u8 = 2;
pub const LARGO_ORDEN: usize = 56;
/// La cabecera de orden que va delante.
const LARGO_CABECERA: usize = 4;
/// Reintentos del RTS, de los datos y de una respuesta de sonda.
const RTS: u8 = 60;
const DATOS: u8 = 15;
const SONDA: u8 = 3;
/// `TXFIFO_FLUSH`: descarta también lo que ya está en los FIFO.
const DESCARTA: u16 = 2;

/// Lugares libres con los que una cola llena vuelve a aceptar.
const HOLGURA: usize = 8;

/// Cómo terminó un envío, según `TX_RESP`.
mod estado {
    pub const BIEN: u16 = 1;
    pub const BIEN_DIRECTO: u16 = 2;
    pub const POR_INTERRUPTOR: u16 = 0x86;
    pub const DORMIA: u16 = 0x88;
    pub const VACIADA: u16 = 0x8e;
    /// El canal es de solo escuchar y todavía no se ha oído a nadie.
    pub const CALLADO: u16 = 0x90;
}

/// La orden de envío, como la llevan las tramas, las balizas y las sondas.
#[derive(Clone, Copy)]
pub struct OrdenTx {
    pub largo: u16,
    pub banderas: u32,
    pub tasa: u32,
    pub sta: u8,
    pub clave: Option<[u8; 16]>,
    pub rts: u8,
    pub datos: u8,
    pub tid: u8,
    /// Cuánto espera despierto el chip lo que venga después.
    pub espera: u16,
}

impl OrdenTx {
    pub fn escribir(&self, a: &mut Arma) {
        let desde = a.largo();
        a.h(self.largo).h(0).w(self.banderas).w(0).w(self.tasa).b(self.sta);
        a.b(if self.clave.is_some() { CIFRA_CCM } else { 0 }).b(0).b(0).bytes(&self.clave.unwrap_or_default());
        // Sin caducidad; la dirección del rasguño la escribe el transporte.
        a.w(0).w(0xffff_ffff).w(0).b(0).b(self.rts).b(self.datos).b(self.tid).h(self.espera).h(0);
        debug_assert_eq!(a.largo() - desde, LARGO_ORDEN);
    }
}

/// Lo que hace falta saber de la cabecera 802.11.
#[derive(Clone, Copy, Debug)]
pub struct Cabeza {
    pub control: u16,
    pub largo: usize,
    pub tid: Option<u8>,
    pub amsdu: bool,
}

impl Cabeza {
    pub fn de(t: &[u8]) -> Option<Cabeza> {
        if t.len() < 10 {
            return None;
        }
        let control = en16(t, 0);
        let mut largo = match control >> 2 & 3 {
            1 => return Some(Cabeza { control, largo: if matches!(control >> 4 & 0xf, 12 | 13) { 10 } else { 16 }.min(t.len()), tid: None, amsdu: false }),
            _ => 24,
        };
        let datos = control >> 2 & 3 == 2;
        if datos && control & 0x300 == 0x300 {
            largo += 6;
        }
        let mut tid = None;
        let mut amsdu = false;
        if datos && control & 0x80 != 0 {
            let q = en8(t, largo);
            tid = Some(q & 0xf);
            amsdu = q & 0x80 != 0;
            largo += 2;
            if control & 0x8000 != 0 {
                largo += 4;
            }
        }
        (t.len() >= largo).then_some(Cabeza { control, largo, tid, amsdu })
    }

    pub fn gestion(&self) -> bool {
        self.control >> 2 & 3 == 0
    }

    pub fn datos(&self) -> bool {
        self.control >> 2 & 3 == 2
    }

    pub fn subtipo(&self) -> u16 {
        self.control >> 4 & 0xf
    }

    /// Una nula, con QoS o sin él.
    pub fn nula(&self) -> bool {
        self.datos() && self.control & 0x40 != 0
    }
}

impl Chip {
    pub fn enviar(&mut self, e: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.t.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.dormido || !self.corre || self.t.caido {
            return Err(ErrorTx::Suspendido);
        }
        if e.formato != Formato::Dot11 || e.fuera_de_canal.is_some() {
            return Err(ErrorTx::NoSoportado);
        }
        let c = Cabeza::de(e.datos).ok_or(ErrorTx::Medida)?;
        let r = self.red(e.interfaz).map_err(|_| ErrorTx::Desconocida)?;
        if self.redes[r].contexto.is_none() {
            return Err(ErrorTx::Desconocida);
        }
        let k = match e.estacion {
            Some(id) => Some(self.esta(id).map_err(|_| ErrorTx::Desconocida)?),
            None => None,
        };
        // Solo los datos van por su estación; lo demás, por la de difusión.
        let suya = k.filter(|k| c.datos() && self.estaciones[*k].puesta);
        let grupo = en8(e.datos, 4) & 1 != 0;
        let con_qos = c.datos() && c.tid.is_some();
        let tid_qos = c.tid.filter(|_| con_qos && !c.nula()).map(|t| t.min(7));
        let lote = suya.zip(tid_qos).and_then(|(k, t)| self.estaciones[k].agrega[usize::from(t)]).filter(|_| e.agregable);
        let cola = match lote {
            Some(a) => a.cola,
            None if e.tras_dtim && r == PAN => COLA_GRUPO,
            None => COLAS[r][e.acceso as usize],
        };
        // En un canal callado el firmware devolvería la trama sin mandarla.
        if self.redes[r].callada || self.t.lugares(cola) == 0 {
            self.llenas |= 1 << e.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let banda = self.canal_de(r).map_or(self.banda(), |c| c.banda);
        let clave = match e.clave {
            None => None,
            Some(cual) => Some(self.llave_para(r, k, cual).ok_or(ErrorTx::NoSoportado)?),
        };

        let respuesta = c.gestion() && c.subtipo() == 5;
        let pide_acuse = c.control & 0xfc == 0x84;
        let partida = c.control & 0x400 != 0;
        let largo = e.datos.len();
        let mut banderas = 0;
        if !grupo && (!e.sin_acuse || respuesta) {
            banderas |= bandera::ACUSE;
        }
        if respuesta {
            banderas |= bandera::HORA;
        }
        if pide_acuse {
            banderas |= bandera::ACUSE | bandera::PIDE_ACUSE;
        } else if !con_qos {
            banderas |= bandera::NUMERA;
        }
        if partida {
            banderas |= bandera::PARTIDA;
        }
        let pedida = e.tasas.first().is_some_and(|t| t.rts);
        if lote.is_some() && self.m.rts_al_agregar() || c.datos() && !grupo && (pedida || self.rts.is_some_and(|u| largo + 4 > usize::from(u))) {
            banderas |= bandera::PROTEGE;
        }
        if lote.is_some() && clave.is_some() {
            banderas |= bandera::CCMP_EN_LOTE;
        }
        if banda == Banda::G2 && self.m.bluetooth() && importa(e.datos, c) {
            banderas |= bandera::SIN_CEDER;
        }
        if (LARGO_CABECERA + LARGO_ORDEN + c.largo) % 4 != 0 {
            banderas |= bandera::RELLENO;
        }
        let con_tabla = suya.filter(|k| self.estaciones[*k].escala.is_some() && self.estaciones[*k].estado == EstadoEstacion::Autorizada);
        let de_tabla = con_tabla.is_some() && e.tasas.is_empty();
        let tasa = if de_tabla {
            banderas |= bandera::DE_TABLA;
            0
        } else {
            self.tasa_de(e, r, banda)
        };
        let orden = OrdenTx {
            largo: largo as u16,
            banderas,
            tasa,
            sta: suya.map_or(DIFUSION[r], |k| self.estaciones[k].sta),
            clave,
            rts: if respuesta { SONDA } else { RTS },
            datos: if respuesta { SONDA } else if pide_acuse { RTS } else { DATOS },
            tid: if pide_acuse { (en16(e.datos, 16) >> 12) as u8 } else { c.tid.filter(|_| con_qos).unwrap_or(SIN_TID as u8) },
            espera: match c.subtipo() {
                0 | 2 if c.gestion() => 3,
                _ if c.gestion() => 2,
                _ => 0,
            },
        };

        // La secuencia va en la cabecera, que se copia para escribirla.
        let mut cabecera = [0u8; 40];
        let copia = cabecera.get_mut(..c.largo).ok_or(ErrorTx::Medida)?;
        copia.copy_from_slice(&e.datos[..c.largo]);
        let numerada = suya.zip(tid_qos).map(|(k, t)| (k, usize::from(t)));
        if con_qos && let Some(donde) = copia.get_mut(22..24) {
            let secuencia = numerada.map_or(0, |(k, t)| self.estaciones[k].secuencias[t]);
            donde.copy_from_slice(&(secuencia << 4 | en16(e.datos, 22) & 0xf).to_le_bytes());
        }
        if e.tras_dtim && r == PAN {
            // Hay más de grupo detrás: que nadie se duerma todavía.
            copia[1] |= 0x20;
        }
        if e.a_dormida
            && let Some(k) = suya
            && let Err(f) = self.dejar_salir(k)
        {
            self.diario.avisar(format!("contestar a la estación dormida {}: {}", self.estaciones[k].e.id, f));
            return Err(ErrorTx::Desconocida);
        }
        // Lo que va por la cola de la red se cuenta por TID: para agregar hay que
        // saber cuándo acabó de salir.
        let contada = suya.filter(|_| lote.is_none()).map(|k| (k, tid_qos.map_or(SIN_TID, usize::from)));
        let mut a = Arma::nueva();
        orden.escribir(&mut a);
        let s = Salida {
            cola,
            orden: &a.0,
            cabecera: &cabecera[..c.largo],
            datos: &e.datos[c.largo..],
            // Con el FCS, el delimitador y lo que agrega el cifrado.
            en_el_aire: largo + 8 + if clave.is_some() { 8 } else { 0 },
            estacion: orden.sta,
            rasguno: Some(Rasguno { puntero: 44, campo: 8 }),
            amsdu: c.amsdu,
            ficha: cerrar(e.marca, e.estacion, e.acceso as u8, contada.map(|(_, t)| t as u8)),
        };
        let hecho = self.mandar(&s, e);
        a.0.fill(0);
        core::hint::black_box(&a.0);
        hecho?;
        if let Some((k, t)) = contada {
            let n = &mut self.estaciones[k].en_vuelo[t];
            *n = n.saturating_add(1);
        }
        if let Some((k, t)) = numerada.filter(|_| !partida) {
            let q = &mut self.estaciones[k].secuencias[t];
            *q = q.wrapping_add(1) & 0xfff;
        }
        Ok(())
    }

    fn mandar(&mut self, s: &Salida, e: &Envio<'_>) -> Result<(), ErrorTx> {
        match self.t.mandar(s) {
            Ok(()) => {
                self.cuenta.tx_tramas = self.cuenta.tx_tramas.wrapping_add(1);
                self.cuenta.tx_bytes = self.cuenta.tx_bytes.wrapping_add(e.datos.len() as u64);
                Ok(())
            }
            Err(f) => Err(match f.causa {
                Causa::Lleno => {
                    self.llenas |= 1 << e.acceso as u8;
                    ErrorTx::ColaLlena
                }
                Causa::Ausente => ErrorTx::Ausente,
                Causa::Argumento => ErrorTx::Medida,
                _ => {
                    self.diario.anotar(format!("poner una trama en la cola {}: {}", s.cola, f));
                    ErrorTx::ColaLlena
                }
            }),
        }
    }

    /// La tasa que se pidió o la más baja de la red, y la antena que toca.
    fn tasa_de(&self, e: &Envio<'_>, r: usize, banda: Banda) -> u32 {
        let basicas = self.redes[r].datos.as_ref().map_or(0, |d| d.tasas_basicas);
        let tasa = e.tasas.first().map_or_else(|| mas_baja(banda, basicas), |t| t.tasa);
        let antenas = match tasa {
            Tasa::Ht { mcs, .. } if mcs >= 8 => self.antenas_tx,
            _ => self.antena(banda),
        };
        al_chip(&tasa, antenas, false, Escrita::V1)
    }

    pub fn antena(&self, banda: Banda) -> u8 {
        if banda == Banda::G2 && self.bt.cargado() {
            return self.antena_sola();
        }
        if self.antenas_tx & self.alterna != 0 { self.alterna } else { self.antena_sola() }
    }

    /// La siguiente de gestión sale por otra antena.
    pub fn alternar(&mut self) {
        let mut a = self.antena(Banda::G5);
        for _ in 0..4 {
            a = if a >= 8 || a == 0 { 1 } else { a << 1 };
            if self.antenas_tx & a != 0 {
                break;
            }
        }
        self.alterna = a;
    }

    // --- Lo que ya salió ----------------------------------------------------------------

    /// Avisa de las que salieron; las que no llevan marca solo cuentan.
    fn terminadas(&mut self, cola: usize, fichas: Vec<Ficha>, como: impl Fn(usize) -> Enviada) {
        let n = fichas.len();
        for (i, f) in fichas.into_iter().enumerate() {
            self.descontar(f.ficha);
            let (marca, estacion, acceso, _) = abrir(f.ficha);
            if marca != 0 {
                self.aire.enviadas.push(Enviada { marca, estacion, tramas: 1, ..como(n - 1 - i) });
            }
            self.mirar_lugar(cola, acceso);
        }
    }

    fn mirar_lugar(&mut self, cola: usize, acceso: u8) {
        let bit = 1u8.checked_shl(u32::from(acceso)).unwrap_or(0);
        if self.llenas & bit != 0 && self.t.lugares(cola) >= HOLGURA {
            self.llenas &= !bit;
            self.aire.hay_lugar |= bit;
        }
    }

    /// `TX_RESP`: una trama sola, o cómo le fue a cada una de una agregación, de la
    /// que se espera después el acuse por bloque.
    pub fn aviso_envio(&mut self, p: &Paq) {
        let d = &p.datos;
        let n = usize::from(en8(d, 0));
        if n == 0 || d.len() < 40 + 4 * n {
            return self.diario.anotar(format!("aviso de envío raro: {} bytes, {} tramas", d.len(), n));
        }
        let quien = en8(d, 33);
        let (tid, sta) = (quien & 0xf, quien >> 4);
        let tasa = del_chip(en32(d, 4), Escrita::V1);
        self.bt.contar_espera(en8(d, 1));
        if n > 1 {
            if let Some(k) = self.de_fw(sta) {
                self.estaciones[k].m.tasa_tx = tasa;
            }
            return;
        }
        let (reintentos, control) = (en8(d, 3), en16(d, 34));
        let como = en16(d, 36) & 0xff;
        let hasta = en32(d, 40) & 0xfff;
        let bien = matches!(como, estado::BIEN | estado::BIEN_DIRECTO);
        let dormia = como == estado::DORMIA;
        let cola = p.cola();
        let en_lote = self.estaciones.iter().any(|s| s.agrega.iter().flatten().any(|a| a.cola == cola));
        let fichas = self.t.reclamar(cola, hasta);
        self.terminadas(cola, fichas, |antes| Enviada {
            acusada: bien || antes > 0,
            dormia: dormia && antes == 0,
            tasa,
            intentos: reintentos.saturating_add(1),
            acusadas: u16::from(bien || antes > 0),
            ..Enviada::default()
        });
        let (gestion, datos) = (control & 0xc == 0, control & 0xc == 8);
        if !bien && gestion {
            self.alternar();
        }
        match como {
            estado::CALLADO => return self.callar(cola),
            estado::POR_INTERRUPTOR => {
                // El firmware dejó de sacar tramas: lo que queda no va a salir.
                if let Err(f) = self.descartar(self.colas_de(0) | if self.pan { self.colas_de(PAN) } else { 0 }) {
                    self.diario.avisar(format!("vaciar las colas tras apagarse la radio: {}", f));
                }
                return;
            }
            estado::VACIADA => return,
            _ => {}
        }
        if !datos {
            return;
        }
        self.contar_envio(sta, 1, u16::from(bien), u32::from(reintentos), tasa);
        let Some(k) = self.de_fw(sta) else { return };
        if !dormia {
            if let Some(x) = &mut self.estaciones[k].escala {
                x.anotar(reintentos, bien);
            }
            self.decidir_tasa(k);
        }
        // Una que se perdió deja un hueco en la ventana del otro lado: se le dice que
        // no la espere.
        if !bien && !dormia && en_lote {
            self.mover_ventana(k, tid, hasta as u16);
        }
    }

    /// Suma lo de un envío a su estación y nota si dejó de contestar.
    fn contar_envio(&mut self, sta: u8, tramas: u16, acusadas: u16, reintentos: u32, tasa: Option<Tasa>) {
        if acusadas < tramas {
            self.cuenta.tx_errores = self.cuenta.tx_errores.wrapping_add(u64::from(tramas - acusadas));
        }
        let Some(k) = self.de_fw(sta) else { return };
        let s = &mut self.estaciones[k];
        s.m.tx_reintentos = s.m.tx_reintentos.wrapping_add(u64::from(reintentos));
        s.m.tx_fallidas = s.m.tx_fallidas.wrapping_add(u64::from(tramas.saturating_sub(acusadas)));
        if tasa.is_some() {
            s.m.tasa_tx = tasa;
        }
        if acusadas > 0 {
            s.fallos_seguidos = 0;
            return;
        }
        s.fallos_seguidos = s.fallos_seguidos.saturating_add(u32::from(tramas));
        // Cincuenta seguidas sin acuse: esa estación ya no está.
        if s.fallos_seguidos >= 50 && !s.dormida {
            s.fallos_seguidos = 0;
            let estacion = s.e.id;
            self.evento(Evento::EstacionPerdida { estacion });
        }
    }

    /// Manda un `BlockAckReq` que corre la ventana de quien recibe.
    fn mover_ventana(&mut self, k: usize, tid: u8, hasta: u16) {
        let (id, interfaz, mac, red) = (self.estaciones[k].e.id, self.estaciones[k].e.interfaz, self.estaciones[k].e.mac, self.estaciones[k].red);
        let Some(propia) = self.redes[red].i.as_ref().map(|i| i.mac) else { return };
        let mut t = [0u8; 20];
        t[0] = 0x84;
        t[4..10].copy_from_slice(&mac);
        t[10..16].copy_from_slice(&propia);
        t[16..18].copy_from_slice(&(u16::from(tid) << 12 | 4).to_le_bytes());
        t[18..20].copy_from_slice(&((hasta & 0xfff) << 4).to_le_bytes());
        let e = Envio { estacion: Some(id), acceso: Acceso::Voz, ..Envio::nuevo(&t, Formato::Dot11, interfaz) };
        if let Err(f) = self.enviar(&e) {
            self.diario.anotar(format!("pedir el acuse de la estación {}: {:?}", id, f));
        }
    }

    /// `BA_NOTIF`: el acuse de una agregación.
    pub fn aviso_lote(&mut self, p: &Paq) {
        let d = &p.datos;
        if d.len() < 28 {
            return self.diario.anotar(format!("acuse por bloque de {} bytes", d.len()));
        }
        let (sta, cola, hasta) = (en8(d, 8), usize::from(en16(d, 20)), u32::from(en16(d, 22)) & 0xfff);
        let (enviadas, acusadas) = (u16::from(en8(d, 24)), u16::from(en8(d, 25)));
        let k = self.de_fw(sta);
        // Puede llegar uno de una cola que ya se dejó.
        if !k.is_some_and(|k| self.estaciones[k].agrega.iter().flatten().any(|a| a.cola == cola)) {
            return;
        }
        let tasa = k.and_then(|k| self.estaciones[k].m.tasa_tx);
        let fichas = self.t.reclamar(cola, hasta);
        self.terminadas(cola, fichas, |_| Enviada { acusada: true, tasa, intentos: 1, acusadas: 1, ..Enviada::default() });
        self.contar_envio(sta, enviadas, acusadas.min(enviadas), 0, None);
        if let Some(k) = k {
            if let Some(x) = &mut self.estaciones[k].escala {
                x.anotar_lote(enviadas, acusadas);
            }
            self.decidir_tasa(k);
        }
    }

    // --- Vaciar y callar ----------------------------------------------------------------------

    /// El canal es de solo escuchar: nada sale hasta oír al punto.
    fn callar(&mut self, cola: usize) {
        for r in 0..self.hay_redes() {
            if self.colas_de(r) >> cola & 1 != 0 && self.redes[r].modo() == Some(Modo::Estacion) {
                self.redes[r].callada = true;
            }
        }
    }

    /// Ya se puede transmitir en esa red.
    pub fn despertar_colas(&mut self, r: usize) {
        if core::mem::take(&mut self.redes[r].callada) {
            for (acceso, cola) in COLAS[r].iter().enumerate() {
                self.mirar_lugar(*cola, acceso as u8);
            }
        }
    }

    /// `TXFIFO_FLUSH`: lo que haya en esas colas ya no sale.
    fn descartar(&mut self, colas: u32) -> Result<(), Fallo> {
        let mut a = Arma::nueva();
        if self.u.api_mayor > 2 {
            a.w(colas).h(DESCARTA).h(0);
        } else {
            a.h(colas as u16).h(DESCARTA);
        }
        self.orden(0x1e, &a).map(drop)
    }

    fn quedan(&self, colas: u32) -> usize {
        (0..20usize).filter(|c| colas >> c & 1 != 0).map(|c| self.t.ocupados(c)).sum()
    }

    /// Lo que tenga en cola una estación que se va: sus colas propias y, si es la
    /// única que las usa, las de la red.
    pub fn tirar_de(&mut self, k: usize) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        let (id, red) = (s.e.id, s.red);
        if s.en_vuelo.iter().all(|n| *n == 0) {
            return Ok(());
        }
        // El firmware descarta por cola y no por estación.
        let sola = self.estaciones.iter().filter(|s| s.red == red).count() == 1;
        if sola {
            self.descartar(self.colas_de(red))?;
        }
        if !self.esperar_salida("lo que quedaba de una estación", |c| c.esta(id).is_ok_and(|k| c.estaciones[k].en_vuelo.iter().all(|n| *n == 0)))? {
            self.diario.anotar(format!("quedaron tramas sin salir de la estación {}", id));
        }
        Ok(())
    }

    /// Todo lo de una red, antes de deshacerla.
    pub fn vaciar_red(&mut self, r: usize) -> Result<(), Fallo> {
        let colas = self.colas_de(r);
        if self.quedan(colas) == 0 {
            return Ok(());
        }
        self.descartar(colas)?;
        if !self.esperar_salida("vaciar las colas de una red", |c| c.quedan(colas) == 0)? {
            self.diario.anotar(format!("quedaron {} tramas sin salir", self.quedan(colas)));
        }
        Ok(())
    }

    /// Hasta 200 ms para que salga lo encolado de una interfaz, o lo descarta.
    pub fn vaciar_interfaz(&mut self, interfaz: u8, tirar: bool) {
        let Ok(r) = self.red(interfaz) else { return };
        let hecho = if tirar {
            self.vaciar_red(r)
        } else {
            let colas = self.colas_de(r);
            self.esperar_salida("vaciar las colas", |c| c.quedan(colas) == 0).map(drop)
        };
        if let Err(f) = hecho {
            self.diario.avisar(format!("vaciar la interfaz {}: {}", interfaz, f));
        }
    }
}

/// Lo que no puede esperar al Bluetooth: entrar a la red y su saludo de claves.
fn importa(t: &[u8], c: Cabeza) -> bool {
    if c.gestion() {
        return matches!(c.subtipo(), 0..=3 | 11);
    }
    // LLC/SNAP y el tipo de EAPOL.
    c.datos() && t.get(c.largo..c.largo + 8).is_some_and(|b| b == [0xaa, 0xaa, 0x03, 0, 0, 0, 0x88, 0x8e])
}

/// La más baja que admite la red, o la de su banda.
pub fn mas_baja(banda: Banda, basicas: u16) -> Tasa {
    let desde = if banda == Banda::G2 { 0 } else { 4 };
    let i = (desde..TASAS_LEGADAS.len()).find(|n| basicas >> n & 1 != 0).unwrap_or(desde);
    Tasa::Legado { x100k: TASAS_LEGADAS[i], preambulo_corto: false }
}
