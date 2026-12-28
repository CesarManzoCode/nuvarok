//! Enviar: a qué cola va cada trama, con qué orden, y qué dice el firmware de las
//! que salieron.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Causa;
use controlador::familias::wifi::{Acceso, Banda, Enviada, Envio, ErrorTx, EstadoEstacion, Evento, Formato, Modo, TASAS_LEGADAS, Tasa};
use intel_wifi::tasas::{al_chip, del_chip};
use intel_wifi::{Arma, Ficha, Paq, Salida, en8, en16, en32};

use crate::chip::{Chip, TID_GESTION, abrir, cerrar};

/// Banderas de `TX_CMD`.
mod bandera {
    pub const CON_TASA: u32 = 1;
    pub const EN_CLARO: u32 = 2;
    pub const URGENTE: u32 = 4;
    pub const RTS: u32 = 8;
}

const RELLENAR: u32 = 1 << 13;
const AMSDU: u32 = 1 << 14;

/// Lugares libres con los que una cola llena vuelve a aceptar.
const HOLGURA: usize = 8;

/// Cada cuánto se avisa que un cliente del punto acusa lo que se le manda.
const AVISO_VIVA: i64 = 5_000_000_000;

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

    /// Una de gestión que se puede guardar para una estación dormida.
    fn guardable(&self) -> bool {
        self.gestion() && matches!(self.subtipo(), 10 | 12 | 13)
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
        if !self.nuevo() {
            return self.enviar_viejo(e, c);
        }
        let (cola, estacion) = self.elegir_cola(e, c)?;
        // Los de wifi 7 no toman nulas del equipo, ni los demás para una estación con
        // HE: esas salen dentro de lo que ordena el punto y las hace el firmware.
        let con_he = |k: usize| self.estaciones[k].e.enlaces.iter().any(|l| l.he.is_some());
        if c.nula() && (self.siete() || estacion.is_none_or(con_he)) {
            return Err(ErrorTx::NoSoportado);
        }
        if self.t.lugares(cola) == 0 {
            self.llenas |= 1 << e.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let autorizada = estacion.is_some_and(|k| self.estaciones[k].estado == EstadoEstacion::Autorizada);
        let corriente = c.datos() && autorizada;
        let mut banderas = 0;
        let mut tasa = 0;
        if e.clave.is_none() {
            banderas |= bandera::EN_CLARO;
        }
        if estacion.is_none() || !e.tasas.is_empty() || !corriente && !self.siete() {
            banderas |= bandera::CON_TASA;
            tasa = self.tasa_de(e);
        } else if !corriente {
            banderas |= bandera::URGENTE;
        }
        if e.tasas.first().is_some_and(|t| t.rts) || self.rts.is_some_and(|r| corriente && e.datos.len() > usize::from(r)) {
            banderas |= bandera::RTS;
        }
        let mut ayuda = (c.largo as u32 / 2) << 8;
        if c.amsdu {
            ayuda |= AMSDU;
        } else if c.largo % 4 != 0 {
            ayuda |= RELLENAR;
        }
        let mut a = Arma::nueva();
        a.h(e.datos.len() as u16);
        if self.v(1, 0x1c, 9) >= 10 {
            a.h(banderas as u16).w(ayuda).ceros(8).w(tasa).ceros(8);
        } else {
            a.h(ayuda as u16).w(banderas).ceros(8).w(tasa);
        }
        // En wifi 7 el firmware lleva solo a las que duermen.
        if e.a_dormida
            && !self.siete()
            && let Some(k) = estacion
            && let Err(f) = self.dejar_salir(k, usize::from(c.tid.unwrap_or(0)), e.fin_de_servicio)
        {
            self.diario.avisar(format!("contestar a la estación dormida {}: {}", self.estaciones[k].e.id, f));
            return Err(ErrorTx::Desconocida);
        }
        let s = Salida {
            cola,
            orden: &a.0,
            cabecera: &e.datos[..c.largo],
            datos: &e.datos[c.largo..],
            en_el_aire: e.datos.len(),
            estacion: 0,
            rasguno: None,
            amsdu: c.amsdu,
            ficha: cerrar(e.marca, e.estacion, e.acceso as u8),
        };
        self.mandar(&s, e)
    }

    pub fn mandar(&mut self, s: &Salida, e: &Envio<'_>) -> Result<(), ErrorTx> {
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

    /// La cola y, si va por la suya, la estación.
    pub fn elegir_cola(&mut self, e: &Envio<'_>, c: Cabeza) -> Result<(usize, Option<usize>), ErrorTx> {
        let i = self.inter(e.interfaz).map_err(|_| ErrorTx::Desconocida)?;
        let modo = self.interfaces[i].i.modo;
        if let Some(id) = e.estacion
            && (modo != Modo::PuntoAcceso || c.datos() || c.guardable() || c.control & 0xfc == 0x84)
        {
            let k = self.esta(id).map_err(|_| ErrorTx::Desconocida)?;
            // Las nulas van con la gestión: no gastan el número de secuencia de su TID.
            let tid = if c.datos() && !c.nula() { usize::from(c.tid.unwrap_or(0)) } else { TID_GESTION };
            let cola = match self.cola_de(k, tid.min(TID_GESTION)) {
                Ok(cola) => cola,
                Err(f) => {
                    self.diario.avisar(format!("cola para la estación {} y el TID {}: {}", id, tid, f));
                    return Err(ErrorTx::Desconocida);
                }
            };
            return Ok((cola, Some(k)));
        }
        let x = &self.interfaces[i];
        let l = match e.enlace {
            Some(n) => x.enlace(n),
            None => x.enlaces.iter().find(|l| l.activo),
        }
        .ok_or(ErrorTx::Desconocida)?;
        let grupo = e.datos.get(4).is_some_and(|b| b & 1 != 0);
        let n = match modo {
            Modo::Monitor => l.monitor,
            Modo::PuntoAcceso if c.datos() && grupo => l.grupo,
            Modo::PuntoAcceso => l.difusion,
            // Fuera de su punto, una estación no tiene por dónde mandar.
            Modo::Estacion => None,
        };
        n.and_then(|n| n.cola).map(|cola| (cola, None)).ok_or(ErrorTx::Desconocida)
    }

    /// La tasa que se pidió o la más baja de la red, y la antena que toca.
    pub fn tasa_de(&self, e: &Envio<'_>) -> u32 {
        let puesto = self.inter(e.interfaz).ok().and_then(|i| {
            let x = &self.interfaces[i];
            let n = x.enlaces.iter().position(|l| e.enlace.map_or(l.activo, |id| l.datos.id == id))?;
            Some((self.canal_de(i, n)?.banda, x.enlaces[n].datos.tasas_basicas))
        });
        let (banda, basicas) = puesto.unwrap_or((Banda::G5, 0));
        let tasa = e.tasas.first().map_or_else(|| mas_baja(banda, basicas), |t| t.tasa);
        let antenas = match tasa {
            Tasa::Legado { .. } => self.antena(banda),
            Tasa::Ht { mcs, .. } if mcs < 8 => self.antena(banda),
            Tasa::Vht { flujos: 1, .. } | Tasa::He { flujos: 1, .. } | Tasa::Eht { flujos: 1, .. } => self.antena(banda),
            _ => self.antenas_tx,
        };
        let ancha = matches!(tasa, Tasa::He { .. } | Tasa::Eht { .. });
        al_chip(&tasa, antenas, ancha && self.m.ldpc, self.escrita)
    }

    pub fn antena(&self, banda: Banda) -> u8 {
        if banda == Banda::G2 && self.bluetooth && !self.siete() {
            return self.antena_sola();
        }
        if self.antenas_tx & self.alterna != 0 { self.alterna } else { self.antenas_tx & self.antenas_tx.wrapping_neg() }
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
    pub fn terminadas(&mut self, cola: usize, fichas: Vec<Ficha>, como: impl Fn(usize) -> Enviada) {
        let n = fichas.len();
        for (i, f) in fichas.into_iter().enumerate() {
            let (marca, estacion, acceso) = abrir(f.ficha);
            if marca == crate::antenas::MARCA {
                self.antenas_dichas(como(n - 1 - i).acusada);
            } else if marca != 0 {
                self.aire.enviadas.push(Enviada { marca, estacion, tramas: 1, ..como(n - 1 - i) });
            }
            let bit = 1u8.checked_shl(u32::from(acceso)).unwrap_or(0);
            if self.llenas & bit != 0 && self.t.lugares(cola) >= HOLGURA {
                self.llenas &= !bit;
                self.aire.hay_lugar |= bit;
            }
        }
    }

    /// `TX_RESP`: una trama sola.
    pub fn aviso_envio(&mut self, p: &Paq) {
        if !self.nuevo() {
            return self.aviso_envio_viejo(p);
        }
        let d = &p.datos;
        if d.len() < 48 || en8(d, 0) != 1 {
            self.diario.anotar(format!("aviso de envío raro: {} bytes, {} tramas", d.len(), en8(d, 0)));
            return;
        }
        let estado = en16(d, 40) & 0xff;
        let bien = matches!(estado, 1 | 2);
        let tasa = del_chip(en32(d, 4), self.escrita);
        let reintentos = en8(d, 3);
        let (tid, sta) = (en8(d, 33) & 0xf, en8(d, 33) >> 4);
        let gestion = en16(d, 34) >> 2 & 3 == 0;
        let cola = usize::from(en16(d, 36));
        let fichas = self.t.reclamar(cola, en32(d, 44) & 0xffff);
        self.terminadas(cola, fichas, |antes| Enviada {
            // El estado es el de la última; las de antes ya se habían dado por buenas.
            acusada: bien || antes > 0,
            dormia: estado == 0x88 && antes == 0,
            tasa,
            intentos: reintentos.saturating_add(1),
            acusadas: u16::from(bien || antes > 0),
            ..Enviada::default()
        });
        if !bien && gestion {
            self.alternar();
        }
        self.contar_envio(sta, 1, u16::from(bien), u32::from(reintentos), tasa.filter(|_| tid < 8));
    }

    /// Suma lo de un envío a su estación y nota si dejó de contestar.
    pub fn contar_envio(&mut self, sta: u8, tramas: u16, acusadas: u16, reintentos: u32, tasa: Option<Tasa>) {
        if acusadas < tramas {
            self.cuenta.tx_errores = self.cuenta.tx_errores.wrapping_add(u64::from(tramas - acusadas));
        }
        let Some(k) = self.de_fw(sta) else { return };
        let ahora = biblioteca::tiempo::monotonico();
        let de_punto = self.inter(self.estaciones[k].e.interfaz).is_ok_and(|i| self.interfaces[i].i.modo == Modo::PuntoAcceso);
        let s = &mut self.estaciones[k];
        s.sueltas = s.sueltas.saturating_sub(tramas);
        if s.sueltas == 0 {
            // Salió la última, que lleva el fin del periodo.
            s.servicio = 0;
        }
        if de_punto && acusadas > 0 && ahora.saturating_sub(s.avisada) >= AVISO_VIVA {
            // Sus acuses dicen que sigue ahí aunque nadie haya marcado la trama.
            s.avisada = ahora;
            self.aire.enviadas.push(Enviada { estacion: Some(s.e.id), acusada: true, tramas: 1, acusadas: 1, intentos: 1, ..Enviada::default() });
        }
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

    /// `BA_NOTIF`: un lote agregado.
    pub fn aviso_lote(&mut self, p: &Paq) {
        if !self.nuevo() {
            return self.aviso_lote_viejo(p);
        }
        let d = &p.datos;
        let n = usize::from(en16(d, 28));
        if d.len() < 32 + 8 * n {
            self.diario.anotar(format!("acuse por bloque de {} bytes con {} colas", d.len(), n));
            return;
        }
        let (sta, enviadas, acusadas) = (en8(d, 4), en16(d, 14), en16(d, 16));
        let tasa = del_chip(en32(d, 24), self.escrita);
        for i in 0..n {
            let (cola, hasta) = (usize::from(en16(d, 32 + 8 * i)), en16(d, 34 + 8 * i));
            let fichas = self.t.reclamar(cola, u32::from(hasta));
            self.terminadas(cola, fichas, |_| Enviada { acusada: true, tasa, intentos: 1, acusadas: 1, ..Enviada::default() });
        }
        self.contar_envio(sta, enviadas, acusadas.min(enviadas), u32::from(en8(d, 7)), tasa);
    }

    /// Hasta 200 ms para que salga lo encolado de una interfaz, o lo descarta.
    pub fn vaciar_interfaz(&mut self, interfaz: u8, tirar: bool) {
        if !self.corre {
            return;
        }
        if tirar {
            let stas: Vec<u8> = self.estaciones.iter().filter(|s| s.e.interfaz == interfaz).flat_map(|s| s.fw.iter().map(|f| f.1)).collect();
            for s in stas {
                if let Err(f) = self.tirar_de(s) {
                    return self.diario.avisar(format!("descartar lo encolado: {}", f));
                }
            }
            return;
        }
        for _ in 0..200 {
            let colas = self.estaciones.iter().filter(|s| s.e.interfaz == interfaz && !s.dormida).flat_map(|s| s.colas.iter().flatten());
            if colas.map(|c| self.t.ocupados(*c)).sum::<usize>() == 0 {
                return;
            }
            controlador::espera::pausa_ms(1);
            self.t.girar();
            self.recoger_todo(64);
        }
    }
}

/// La más baja que admite la red, o la de su banda.
pub fn mas_baja(banda: Banda, basicas: u16) -> Tasa {
    let desde = if banda == Banda::G2 { 0 } else { 4 };
    let i = (desde..TASAS_LEGADAS.len()).find(|n| basicas >> n & 1 != 0).unwrap_or(desde);
    Tasa::Legado { x100k: TASAS_LEGADAS[i], preambulo_corto: false }
}

/// La categoría de una trama por su TID; la gestión va con la voz.
pub fn acceso_de(tid: usize) -> Acceso {
    if tid >= TID_GESTION { Acceso::Voz } else { Acceso::de_tid(tid as u8) }
}
