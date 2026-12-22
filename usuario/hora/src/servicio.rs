//! El bucle del servicio: un hilo que espera en un puerto a sus clientes, las
//! respuestas de los servidores, los avisos de `red` y los de energía. Los
//! nombres se resuelven en un hilo aparte para no dejar de atender.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::net::IpAddr;

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, modo_espera, senales};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, monotonico, pared};
use nv::{Canal, Error, Evento, Puerto, Recurso, eprintln, hilo, println};

use red::cliente::{Cliente as Red, DirSocket, SocketIp, Suscripcion};
use red::protocolo::{evento, familia};
use red::trama::DirIp;

use crate::disciplina::{Correccion, Disciplina, Umbrales, fin_de_mes};
use crate::filtro::{Filtro, Muestra, Papel, seleccionar};
use crate::ntp::{self, Rechazo};
use crate::protocolo::{Escritor, Estado, InfoServidor, Lector, Politica, intercalar, modo, orden, origen, papel, rechazo};

/// El conjunto que usa cualquier sistema si nadie elige servidores.
const PREDETERMINADO: &str = "pool.ntp.org";
/// Direcciones que se toman de un conjunto.
const DIRECCIONES_DEL_CONJUNTO: u16 = 4;
const MAX_SERVIDORES: usize = 16;
const MAX_CLIENTES: usize = 16;
const SEGUNDO: i64 = 1_000_000_000;
/// Consultas seguidas al empezar, y cada cuánto.
const RAFAGA: u32 = 4;
const ENTRE_RAFAGA: i64 = 2 * SEGUNDO;
const ESPERA_RESPUESTA: i64 = 2 * SEGUNDO;
/// Cuánto se espera a que todos terminen su ráfaga antes de la primera corrección.
const ESPERA_RONDA: i64 = 10 * SEGUNDO;
const ESPERA_NOMBRE: Duracion = Duracion::desde_s(10);
/// Reintento de un nombre que no se resolvió: empieza aquí y se duplica.
const REINTENTO_NOMBRE: i64 = 64 * SEGUNDO;
/// Un aviso de red repetido antes de esto no lanza otra ráfaga.
const ENTRE_AVISOS_DE_RED: i64 = 10 * SEGUNDO;
/// Cada cuánto se guarda la hora en el RTC (lo de un Linux normal).
const ENTRE_GUARDADOS: i64 = 11 * 60 * SEGUNDO;
const PILA_RESOLUTOR: usize = 96 * 1024;

const CLAVE_ENERGIA: u64 = 1 << 32;
const CLAVE_RED: u64 = 2 << 32;
const CLAVE_NOMBRES: u64 = 3 << 32;
const BASE_CLIENTE: u64 = 4 << 32;
const BASE_SOCKET: u64 = 5 << 32;

/// Lo que el servicio recibe de quien lo lanza.
pub struct Entradas {
    /// El primer cliente. Cuando se cierra, el servicio termina.
    pub control: Canal,
    pub red: Option<Canal>,
    pub reloj: Option<Recurso>,
}

/// Un servidor que se pidió usar, con nombre o dirección.
struct Pedido {
    nombre: String,
    puerto: u16,
    direcciones: u16,
    origen: u32,
    resolviendo: bool,
    /// Cuándo volver a resolver (`i64::MAX` = no hace falta).
    reintentar: i64,
    espera: i64,
}

struct Pendiente {
    socket: SocketIp,
    marca: u64,
    pared: i64,
    mono: i64,
    /// Ya se rechazó algo que llegó mientras se esperaba.
    rechazada: bool,
}

/// Una dirección que se consulta.
struct Fuente {
    clave: u64,
    nombre: String,
    origen: u32,
    destino: DirSocket,
    sondeo: u32,
    /// Un KoD `RATE` lo sube y no vuelve a bajar.
    sondeo_minimo: u32,
    estabilidad: i32,
    rafaga: u32,
    proximo: i64,
    pendiente: Option<Pendiente>,
    filtro: Filtro,
    papel: Papel,
    info: InfoServidor,
}

type Resueltos = Arc<Mutex<Vec<(String, u16, Result<Vec<DirIp>, String>)>>>;

struct Servicio {
    puerto: Puerto,
    clientes: Vec<(u64, Canal)>,
    siguiente_clave: u64,
    red: Option<Red>,
    suscripcion: Option<Suscripcion>,
    reloj: Option<Recurso>,
    energia: Option<nv::energia::Oyente>,
    resueltos: Resueltos,
    hay_nombres: Arc<Evento>,
    politica: Politica,
    pedidos: Vec<Pedido>,
    fuentes: Vec<Fuente>,
    disciplina: Disciplina,
    estado: Estado,
    /// Cuándo acaba la corrección de fase en curso.
    fin_de_fase: i64,
    /// Plazo de la ronda que se espera completa (0 = no hay).
    ronda_hasta: i64,
    ultima_muestra: i64,
    /// Instante de pared del segundo intercalar anunciado.
    intercalar_en: Option<(i64, u32)>,
    intercalar_hecho_hasta: i64,
    red_hasta: i64,
    /// Cuándo toca guardar en el RTC.
    proximo_guardado: i64,
    fallo_rtc: bool,
}

/// Corre el servicio en el hilo que lo llama.
pub fn servir(entradas: Entradas) -> i64 {
    match Servicio::nuevo(entradas) {
        Ok(mut s) => s.atender(),
        Err((que, e)) => {
            eprintln!("hora: {} falló: {} ({:?}); el servicio no arranca", que, e.nombre(), e);
            -(e as i64)
        }
    }
}

fn numero_azar() -> Result<u64, Error> {
    let mut b = [0u8; 8];
    nv::llamada::azar_obtener(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn literal(nombre: &str) -> Option<DirIp> {
    match nombre.parse::<IpAddr>().ok()? {
        IpAddr::V4(a) => Some(DirIp::V4(a.octets())),
        IpAddr::V6(a) => Some(DirIp::V6(a.octets())),
    }
}

impl Servicio {
    fn nuevo(entradas: Entradas) -> Result<Servicio, (&'static str, Error)> {
        let puerto = Puerto::crear().map_err(|e| ("PuertoCrear", e))?;
        let hay_nombres = Arc::new(Evento::crear().map_err(|e| ("EventoCrear", e))?);
        puerto
            .observar(&hay_nombres, CLAVE_NOMBRES, senales::SENALADO, modo_espera::NIVEL)
            .map_err(|e| ("ObjetoEsperarAsincrono (nombres)", e))?;
        let energia = match nv::energia::oyente("hora") {
            Ok(o) => match puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => Some(o),
                Err(e) => {
                    eprintln!("hora: no se puede observar la energía: {} ({:?}); no sabrá cuándo se reanuda", e.nombre(), e);
                    None
                }
            },
            Err(e) => {
                eprintln!("hora: sin eventos de energía ({}): no sabrá cuándo se reanuda", e.nombre());
                None
            }
        };
        let red = entradas.red.map(Red::nuevo);
        if red.is_none() {
            eprintln!("hora: sin canal con «red»: no hay con qué consultar ningún servidor");
        }
        let mut s = Servicio {
            puerto,
            clientes: Vec::new(),
            siguiente_clave: 0,
            suscripcion: None,
            estado: Estado { puede_corregir: entradas.reloj.is_some(), escucha_energia: energia.is_some(), ..Estado::default() },
            red,
            reloj: entradas.reloj,
            energia,
            resueltos: Arc::new(Mutex::new(Vec::new())),
            hay_nombres,
            politica: Politica::default(),
            pedidos: Vec::new(),
            fuentes: Vec::new(),
            disciplina: Disciplina::default(),
            fin_de_fase: i64::MAX,
            ronda_hasta: 0,
            ultima_muestra: 0,
            intercalar_en: None,
            intercalar_hecho_hasta: 0,
            red_hasta: 0,
            proximo_guardado: 0,
            fallo_rtc: false,
        };
        s.agregar_cliente(entradas.control).map_err(|e| ("ObjetoEsperarAsincrono (control)", e))?;
        if let Some(r) = &s.red {
            match r.suscribir() {
                Ok(sus) => {
                    s.puerto
                        .observar(sus.canal(), CLAVE_RED, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
                        .map_err(|e| ("ObjetoEsperarAsincrono (avisos de red)", e))?;
                    s.suscripcion = Some(sus);
                    s.estado.escucha_red = true;
                }
                Err(e) => eprintln!("hora: red no acepta la suscripción a sus avisos: {}", e),
            }
        }
        s.aplicar_origenes();
        s.ronda_hasta = monotonico() + ESPERA_RONDA;
        Ok(s)
    }

    fn avisar(&mut self, texto: String) {
        println!("hora: {}", texto);
        self.estado.aviso = texto;
    }

    fn agregar_cliente(&mut self, canal: Canal) -> Result<(), Error> {
        let clave = BASE_CLIENTE + self.siguiente_clave;
        self.siguiente_clave += 1;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.clientes.push((clave, canal));
        Ok(())
    }

    // --- Bucle ----------------------------------------------------------------------------------

    fn atender(&mut self) -> i64 {
        let control = BASE_CLIENTE;
        loop {
            let plazo = self.proximo_plazo();
            let paquetes = match self.puerto.esperar_varios(32, plazo) {
                Ok(p) => p,
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => Vec::new(),
                Err(e) => {
                    eprintln!("hora: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            };
            for p in paquetes {
                match p.clave {
                    CLAVE_ENERGIA => self.atender_energia(),
                    CLAVE_RED => self.atender_red(),
                    CLAVE_NOMBRES => self.atender_nombres(),
                    clave if clave >= BASE_SOCKET => self.atender_socket(clave),
                    clave => self.atender_cliente(clave),
                }
            }
            if !self.clientes.iter().any(|c| c.0 == control) {
                // Nadie manda ya en el servicio: el reloj queda con su deriva corregida.
                self.poner_ajuste(self.disciplina.deriva_ppb);
                self.guardar_rtc();
                return 0;
            }
            self.tareas_de_tiempo();
        }
    }

    fn proximo_plazo(&self) -> i64 {
        let mut plazo = self.fin_de_fase;
        for f in &self.fuentes {
            if let Some(p) = &f.pendiente {
                plazo = plazo.min(p.mono + ESPERA_RESPUESTA);
            } else if !f.info.descartado {
                plazo = plazo.min(f.proximo);
            }
        }
        for p in &self.pedidos {
            if !p.resolviendo {
                plazo = plazo.min(p.reintentar);
            }
        }
        if self.ronda_hasta != 0 {
            plazo = plazo.min(self.ronda_hasta);
        }
        if self.se_guarda() {
            plazo = plazo.min(self.proximo_guardado);
        }
        if let Some((en, _)) = self.intercalar_en {
            plazo = plazo.min(monotonico().saturating_add((en - pared()).max(0)));
        }
        plazo
    }

    fn tareas_de_tiempo(&mut self) {
        let ahora = monotonico();
        if ahora >= self.fin_de_fase {
            self.fin_de_fase = i64::MAX;
            self.poner_ajuste(self.disciplina.deriva_ppb);
        }
        for k in 0..self.fuentes.len() {
            let f = &self.fuentes[k];
            if let Some(rechazada) = f.pendiente.as_ref().filter(|p| ahora >= p.mono + ESPERA_RESPUESTA).map(|p| p.rechazada) {
                self.soltar_pendiente(k);
                let f = &mut self.fuentes[k];
                if !rechazada {
                    f.info.rechazo = rechazo::SIN_RESPUESTA;
                }
                self.programar(k, ahora);
                self.seleccionar_y_corregir();
            }
            let f = &self.fuentes[k];
            if f.pendiente.is_none() && !f.info.descartado && ahora >= f.proximo {
                self.consultar(k, ahora);
            }
        }
        for k in 0..self.pedidos.len() {
            if !self.pedidos[k].resolviendo && ahora >= self.pedidos[k].reintentar {
                self.resolver(k);
            }
        }
        if self.ronda_hasta != 0 && ahora >= self.ronda_hasta {
            self.ronda_hasta = 0;
            self.seleccionar_y_corregir();
        }
        self.intercalar_si_toca();
        if ahora >= self.proximo_guardado {
            self.guardar_rtc();
        }
    }

    /// El RTC solo recibe una hora medida y que este servicio gobierna: nunca
    /// al observar.
    fn se_guarda(&self) -> bool {
        self.politica.guardar_rtc && self.politica.modo == modo::DISCIPLINAR && self.reloj.is_some() && self.estado.sincronizado
    }

    fn guardar_rtc(&mut self) {
        if !self.se_guarda() {
            return;
        }
        self.proximo_guardado = monotonico() + ENTRE_GUARDADOS;
        let Some(reloj) = &self.reloj else { return };
        match reloj.guardar_reloj_pared() {
            Ok(()) => self.fallo_rtc = false,
            Err(e) => {
                self.fallo_rtc = true;
                self.avisar(format!("RelojParedGuardar falló: {} ({:?}): la hora no queda en el RTC", e.nombre(), e));
            }
        }
    }

    // --- Consultas ------------------------------------------------------------------------------

    fn soltar_pendiente(&mut self, k: usize) {
        if self.fuentes[k].pendiente.take().is_some() {
            let _ = self.puerto.cancelar_espera(self.fuentes[k].clave);
        }
    }

    fn intervalo(&self, f: &Fuente) -> i64 {
        (1i64 << f.sondeo) * SEGUNDO
    }

    /// Cuándo toca la consulta siguiente.
    fn programar(&mut self, k: usize, ahora: i64) {
        let f = &mut self.fuentes[k];
        // Lo que no contesta se consulta cada vez menos: sin red no se gasta.
        if f.info.alcance == 0 && f.info.enviados >= u64::from(RAFAGA) && f.rafaga == 0 {
            f.sondeo = (f.sondeo + 1).min(self.politica.sondeo_maximo.max(f.sondeo_minimo));
        }
        f.proximo = if f.rafaga > 0 { ahora + ENTRE_RAFAGA } else { ahora + (1i64 << f.sondeo) * SEGUNDO };
        f.info.intervalo_s = 1 << f.sondeo;
    }

    /// Envía una consulta por un socket nuevo en un puerto al azar (RFC 9109).
    fn consultar(&mut self, k: usize, ahora: i64) {
        let Some(red) = &self.red else {
            self.fuentes[k].proximo = i64::MAX;
            return;
        };
        let destino = self.fuentes[k].destino;
        let clase = match destino.ip {
            DirIp::V4(_) => familia::IPV4,
            DirIp::V6(_) => familia::IPV6,
        };
        let clave = self.fuentes[k].clave;
        let enviada = (|| -> Result<Pendiente, String> {
            let azar = numero_azar().map_err(|e| format!("azar: {}", e.nombre()))?;
            let mut intento = 0;
            let socket = loop {
                let puerto = 49152 + ((azar >> (14 * intento)) % 16384) as u16;
                match red.abrir_udp_ip(puerto, 0, u32::from(clase)) {
                    Ok(s) => break s,
                    Err(red::ErrorRed::PuertoOcupado) if intento < 3 => intento += 1,
                    Err(e) => return Err(format!("abrir un socket UDP: {}", e)),
                }
            };
            let marca = numero_azar().map_err(|e| format!("azar: {}", e.nombre()))?.max(1);
            self.puerto
                .observar(socket.canal(), clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
                .map_err(|e| format!("observar el socket: {}", e.nombre()))?;
            let (mono, hora) = (monotonico(), pared());
            if let Err(e) = socket.enviar_a(destino, &ntp::consulta(marca)) {
                let _ = self.puerto.cancelar_espera(clave);
                return Err(format!("enviar: {}", e));
            }
            Ok(Pendiente { socket, marca, pared: hora, mono, rechazada: false })
        })();
        let f = &mut self.fuentes[k];
        f.info.alcance = (f.info.alcance << 1) & 0xff;
        f.rafaga = f.rafaga.saturating_sub(1);
        match enviada {
            Ok(p) => {
                f.info.enviados += 1;
                f.pendiente = Some(p);
            }
            Err(texto) => {
                f.info.rechazo = rechazo::NO_SE_PUDO_ENVIAR;
                f.info.enviados += 1;
                f.rafaga = 0;
                let nombre = f.nombre.clone();
                self.estado.aviso = format!("{} ({}): no se pudo {}", nombre, destino, texto);
                self.programar(k, ahora);
            }
        }
    }

    fn atender_socket(&mut self, clave: u64) {
        let Some(k) = self.fuentes.iter().position(|f| f.clave == clave) else { return };
        loop {
            let Some(p) = &self.fuentes[k].pendiente else { return };
            let leido = p.socket.leer();
            let (mono4, marca, t1, mono1) = (monotonico(), p.marca, p.pared, p.mono);
            let datagrama = match leido {
                Ok(d) => d,
                Err(red::ErrorRed::Sistema(Error::DebeEsperar)) => return,
                // El envío falló o el otro lado dijo que ahí no hay nadie.
                Err(e) => {
                    self.soltar_pendiente(k);
                    let f = &mut self.fuentes[k];
                    f.info.rechazo = rechazo::NO_SE_PUDO_ENVIAR;
                    f.rafaga = 0;
                    self.estado.aviso = format!("{} ({}): {}", self.fuentes[k].nombre, self.fuentes[k].destino, e);
                    self.programar(k, mono4);
                    return;
                }
            };
            let destino = self.fuentes[k].destino;
            if datagrama.remoto.ip != destino.ip || datagrama.remoto.puerto != destino.puerto {
                continue;
            }
            let paquete = ntp::Paquete::leer(&datagrama.datos);
            let juicio = paquete.map_or(Err(Rechazo::Formato), |p| ntp::validar(&p, marca).map(|()| p));
            match juicio {
                Ok(respuesta) => {
                    self.soltar_pendiente(k);
                    self.aceptar(k, &respuesta, t1, mono1, mono4);
                    self.programar(k, mono4);
                    self.seleccionar_y_corregir();
                    return;
                }
                Err(motivo) => {
                    let f = &mut self.fuentes[k];
                    f.info.rechazados += 1;
                    f.info.rechazo = match motivo {
                        Rechazo::Formato => rechazo::FORMATO,
                        Rechazo::Origen => rechazo::ORIGEN,
                        Rechazo::Kod(_) => rechazo::KOD,
                        Rechazo::SinSincronizar => rechazo::SIN_SINCRONIZAR,
                        Rechazo::Lejano => rechazo::LEJANO,
                    };
                    match motivo {
                        // Puede ser un intruso: se sigue esperando la respuesta buena.
                        Rechazo::Formato | Rechazo::Origen => {
                            if let Some(p) = &mut f.pendiente {
                                p.rechazada = true;
                            }
                            continue;
                        }
                        Rechazo::Kod(codigo) => self.obedecer_kod(k, codigo),
                        Rechazo::SinSincronizar | Rechazo::Lejano => {
                            f.filtro.vaciar();
                            f.rafaga = 0;
                        }
                    }
                    self.soltar_pendiente(k);
                    self.programar(k, mono4);
                    self.seleccionar_y_corregir();
                    return;
                }
            }
        }
    }

    /// Kiss-o'-Death (RFC 5905, 7.4): `DENY` y `RSTR` piden no volver; `RATE` y
    /// los demás, consultar menos.
    fn obedecer_kod(&mut self, k: usize, codigo: [u8; 4]) {
        let f = &mut self.fuentes[k];
        f.info.kod = codigo;
        f.rafaga = 0;
        f.filtro.vaciar();
        if &codigo == b"DENY" || &codigo == b"RSTR" {
            f.info.descartado = true;
        } else {
            f.sondeo = (f.sondeo + 1).min(17);
            f.sondeo_minimo = f.sondeo;
        }
        let texto = format!(
            "{} ({}) contestó Kiss-o'-Death «{}»: {}",
            f.nombre,
            f.destino,
            String::from_utf8_lossy(&codigo),
            if f.info.descartado { String::from("no se le vuelve a consultar") } else { format!("se le consulta cada {} s", 1u64 << f.sondeo) }
        );
        self.avisar(texto);
    }

    fn aceptar(&mut self, k: usize, r: &ntp::Paquete, t1: i64, mono1: i64, mono4: i64) {
        // La hora de salida y la de llegada se miden con el monotónico: una
        // corrección del reloj entre las dos no ensucia la muestra.
        let ida_y_vuelta = mono4 - mono1;
        let marca1 = ntp::marca_desde_ns(t1);
        let marca4 = ntp::marca_desde_ns(t1.saturating_add(ida_y_vuelta));
        let ida = ntp::diferencia_ns(r.recepcion, marca1);
        let vuelta = ntp::diferencia_ns(r.transmision, marca4);
        let desfase = ((i128::from(ida) + i128::from(vuelta)) / 2) as i64;
        let retardo = (ida_y_vuelta - ntp::diferencia_ns(r.transmision, r.recepcion)).max(1000);
        let precision = 1_000_000_000i64 >> u32::from(r.precision.unsigned_abs().min(30));
        let f = &mut self.fuentes[k];
        f.filtro.agregar(Muestra {
            desfase_mono: t1.saturating_sub(mono1).saturating_add(desfase),
            retardo,
            dispersion: precision.min(SEGUNDO / 100) + 1000,
            retardo_raiz: ntp::corto_a_ns(r.retardo_raiz),
            dispersion_raiz: ntp::corto_a_ns(r.dispersion_raiz),
            instante: mono4,
            estrato: r.estrato,
            li: r.li,
        });
        f.info.aceptados += 1;
        f.info.alcance |= 1;
        f.info.estrato = u32::from(r.estrato);
        f.info.rechazo = rechazo::NINGUNO;
    }

    // --- Selección y disciplina -----------------------------------------------------------------

    fn seleccionar_y_corregir(&mut self) {
        let ahora = monotonico();
        if self.ronda_hasta != 0 {
            let falta = self.pedidos.iter().any(|p| p.resolviendo)
                || self.fuentes.iter().any(|f| !f.info.descartado && (f.rafaga > 0 || f.pendiente.is_some()));
            if ahora < self.ronda_hasta && (falta || self.fuentes.is_empty()) {
                return;
            }
            self.ronda_hasta = 0;
        }
        let candidatos: Vec<_> = self
            .fuentes
            .iter()
            .map(|f| if f.info.descartado || f.info.alcance == 0 { None } else { f.filtro.estimar(ahora, self.disciplina.deriva_ppb) })
            .collect();
        let seleccion = seleccionar(&candidatos);
        for (f, p) in self.fuentes.iter_mut().zip(&seleccion.papeles) {
            f.papel = *p;
        }
        let nueva = candidatos.iter().zip(&seleccion.papeles).filter_map(|(c, p)| {
            matches!(p, Papel::Combinado | Papel::Elegido).then_some(c.as_ref()?.instante)
        });
        let nueva = nueva.max().unwrap_or(0);
        let Some(combinada) = seleccion.resultado else {
            if candidatos.iter().any(Option::is_some) {
                self.estado.sin_mayoria += 1;
                self.estado.sincronizado = false;
                self.avisar(String::from("los servidores no se ponen de acuerdo en mayoría: el reloj no se toca"));
            }
            return;
        };
        // Una muestra ya usada no vuelve a corregir.
        if nueva <= self.ultima_muestra {
            return;
        }
        self.ultima_muestra = nueva;
        let desfase = combinada.desfase_mono.saturating_sub(pared().saturating_sub(monotonico()));
        self.estado.sincronizado = true;
        self.estado.estrato = u32::from(combinada.estrato) + 1;
        self.estado.desfase_ns = desfase;
        self.estado.variacion_ns = combinada.variacion;
        self.estado.distancia_ns = combinada.distancia;
        self.estado.actualizaciones += 1;
        self.anunciar_intercalar(combinada.li);
        let salto_ns = i64::from(self.politica.salto_ms) * 1_000_000;
        self.disciplina.anotar(ahora, combinada.desfase_mono, salto_ns);
        self.estado.deriva_ppb = self.disciplina.deriva_ppb;
        self.adaptar(desfase, combinada.variacion);
        if self.politica.modo == modo::OBSERVAR || self.reloj.is_none() {
            return;
        }
        let umbrales = Umbrales {
            salto_ns,
            enorme_ns: i64::from(self.politica.enorme_s) * SEGUNDO,
            max_ajuste_ppb: i64::from(self.politica.max_ajuste_ppb),
        };
        let intervalo_s = self
            .fuentes
            .iter()
            .filter(|f| f.papel == Papel::Elegido)
            .map(|f| self.intervalo(f) / SEGUNDO)
            .next()
            .unwrap_or(1 << self.politica.sondeo_minimo);
        match self.disciplina.corregir(desfase, intervalo_s, &umbrales) {
            Correccion::Saltar { ns, enorme } => self.saltar(ns, enorme),
            Correccion::Ajustar { ppb, duracion_ns } => {
                self.poner_ajuste(ppb);
                self.fin_de_fase = if duracion_ns > 0 { ahora.saturating_add(duracion_ns) } else { i64::MAX };
            }
        }
    }

    /// Alarga el intervalo mientras el desfase quepa en el ruido y lo acorta si no.
    fn adaptar(&mut self, desfase: i64, variacion: i64) {
        let tranquilo = desfase.unsigned_abs() < 4 * variacion.max(1_000_000).unsigned_abs();
        let (minimo, maximo) = (self.politica.sondeo_minimo, self.politica.sondeo_maximo);
        for f in &mut self.fuentes {
            if f.rafaga > 0 || f.info.alcance == 0 {
                continue;
            }
            f.estabilidad = if tranquilo { f.estabilidad.max(0) + 1 } else { f.estabilidad.min(0) - 1 };
            if f.estabilidad >= 4 {
                f.sondeo += 1;
                f.estabilidad = 0;
            } else if f.estabilidad <= -2 {
                f.sondeo = f.sondeo.saturating_sub(1);
                f.estabilidad = 0;
            }
            f.sondeo = f.sondeo.clamp(minimo.max(f.sondeo_minimo), maximo.max(f.sondeo_minimo));
        }
    }

    fn poner_ajuste(&mut self, ppb: i64) {
        let ppb = if self.politica.modo == modo::OBSERVAR { 0 } else { ppb };
        let Some(reloj) = &self.reloj else { return };
        if ppb == self.estado.ajuste_ppb {
            return;
        }
        match reloj.ajustar_reloj_pared(ppb) {
            Ok(()) => self.estado.ajuste_ppb = ppb,
            Err(e) => self.avisar(format!("RelojParedAjustar({} ppb) falló: {} ({:?})", ppb, e.nombre(), e)),
        }
    }

    fn saltar(&mut self, ns: i64, enorme: bool) {
        self.fin_de_fase = i64::MAX;
        self.poner_ajuste(self.disciplina.deriva_ppb);
        let Some(reloj) = &self.reloj else { return };
        match reloj.fijar_hora_pared(pared().saturating_add(ns)) {
            Ok(()) => {
                self.estado.saltos += 1;
                self.estado.ultimo_salto_ns = ns;
                let texto = format!(
                    "el reloj {} de golpe {} ms{}",
                    if ns < 0 { "se atrasa" } else { "se adelanta" },
                    ns.unsigned_abs() / 1_000_000,
                    if enorme { " (desfase enorme, fuera de la corrección normal)" } else { "" }
                );
                self.avisar(texto);
            }
            Err(e) => self.avisar(format!("RelojParedFijar falló: {} ({:?})", e.nombre(), e)),
        }
    }

    fn anunciar_intercalar(&mut self, li: u8) {
        let cual = u32::from(li);
        if self.politica.intercalar == intercalar::IGNORAR || pared() < self.intercalar_hecho_hasta {
            return;
        }
        if cual == 0 {
            self.intercalar_en = None;
        } else if self.intercalar_en.is_none() {
            self.intercalar_en = Some((fin_de_mes(pared()), cual));
        }
        self.estado.intercalar_pendiente = self.intercalar_en.map_or(0, |i| i.1);
    }

    /// Al llegar el segundo intercalar, la hora verdadera se mueve un segundo:
    /// se mueven las muestras ya tomadas y el reloj lo sigue según la política.
    fn intercalar_si_toca(&mut self) {
        let Some((en, cual)) = self.intercalar_en else { return };
        if pared() < en {
            return;
        }
        // Agregar un segundo: la hora verdadera queda un segundo atrás.
        let ns = if cual == u32::from(ntp::LI_AGREGAR) { -SEGUNDO } else { SEGUNDO };
        self.intercalar_en = None;
        self.estado.intercalar_pendiente = 0;
        // Los servidores pueden seguir anunciándolo un rato.
        self.intercalar_hecho_hasta = en.saturating_add(86_400 * SEGUNDO);
        for f in &mut self.fuentes {
            f.filtro.desplazar(ns);
        }
        self.disciplina.desplazar(ns);
        self.avisar(format!("segundo intercalar: {}", if ns < 0 { "se agrega un segundo" } else { "se quita un segundo" }));
        if self.politica.modo == modo::OBSERVAR {
            return;
        }
        if self.politica.intercalar == intercalar::SALTAR {
            self.saltar(ns, false);
        } else {
            let tope = i64::from(self.politica.max_ajuste_ppb).max(1);
            let ppb = (self.disciplina.deriva_ppb + if ns < 0 { -tope } else { tope }).clamp(-tope, tope);
            let efectiva = (ppb - self.disciplina.deriva_ppb).unsigned_abs().max(1);
            self.poner_ajuste(ppb);
            self.fin_de_fase = monotonico().saturating_add((SEGUNDO as u64 / efectiva) as i64 * SEGUNDO);
        }
    }

    // --- Servidores -----------------------------------------------------------------------------

    fn agregar_pedido(&mut self, nombre: &str, puerto: u16, direcciones: u16, origen: u32) -> Result<(), Error> {
        if nombre.is_empty() || nombre.len() > 253 || puerto == 0 || !(1..=DIRECCIONES_DEL_CONJUNTO).contains(&direcciones) {
            return Err(Error::ArgumentoInvalido);
        }
        if self.pedidos.iter().any(|p| p.nombre == nombre && p.puerto == puerto) {
            return Err(Error::YaExiste);
        }
        if self.pedidos.len() >= MAX_SERVIDORES {
            return Err(Error::SinRecursos);
        }
        self.pedidos.push(Pedido {
            nombre: String::from(nombre),
            puerto,
            direcciones,
            origen,
            resolviendo: false,
            reintentar: i64::MAX,
            espera: REINTENTO_NOMBRE,
        });
        self.resolver(self.pedidos.len() - 1);
        Ok(())
    }

    fn quitar_pedido(&mut self, k: usize) {
        let p = self.pedidos.remove(k);
        let mut n = 0;
        while n < self.fuentes.len() {
            if self.fuentes[n].nombre == p.nombre && self.fuentes[n].destino.puerto == p.puerto {
                self.soltar_pendiente(n);
                self.fuentes.remove(n);
            } else {
                n += 1;
            }
        }
    }

    /// Pone o quita los pedidos que la política y DHCP mandan.
    fn aplicar_origenes(&mut self) {
        let de_dhcp: Vec<String> = match (&self.red, self.politica.dhcp) {
            (Some(r), true) => match r.servidores_ntp() {
                Ok(lista) => lista.iter().map(|e| red::cliente::texto_ip(&e.direccion)).collect(),
                Err(e) => {
                    eprintln!("hora: red no dio los servidores de DHCP: {}", e);
                    Vec::new()
                }
            },
            _ => Vec::new(),
        };
        let mut k = 0;
        while k < self.pedidos.len() {
            let p = &self.pedidos[k];
            let sobra = (p.origen == origen::DHCP && !de_dhcp.contains(&p.nombre))
                || (p.origen == origen::PREDETERMINADO && !self.politica.predeterminados);
            if sobra {
                self.quitar_pedido(k);
            } else {
                k += 1;
            }
        }
        for direccion in de_dhcp {
            // Ya puesto o sin lugar: no es un fallo.
            let _ = self.agregar_pedido(&direccion, ntp::PUERTO, 1, origen::DHCP);
        }
        if self.politica.predeterminados {
            let _ = self.agregar_pedido(PREDETERMINADO, ntp::PUERTO, DIRECCIONES_DEL_CONJUNTO, origen::PREDETERMINADO);
        }
    }

    fn resolver(&mut self, k: usize) {
        let p = &mut self.pedidos[k];
        p.reintentar = i64::MAX;
        let (nombre, puerto) = (p.nombre.clone(), p.puerto);
        if let Some(ip) = literal(&nombre) {
            self.poner_fuentes(k, &[ip]);
            return;
        }
        let otro = match &self.red {
            Some(r) => r.conectar().map_err(|e| e.to_string()),
            None => Err(String::from("no hay red")),
        };
        let resueltos = self.resueltos.clone();
        let aviso = self.hay_nombres.clone();
        let lanzado = otro.and_then(|cliente| {
            let nombre = nombre.clone();
            hilo::crear(
                "hora-nombres",
                PILA_RESOLUTOR,
                Box::new(move || {
                    let mut resolutor = red::dns::Resolutor::nuevo();
                    let r = resolutor
                        .resolver_direcciones(&cliente, &nombre, ESPERA_NOMBRE)
                        .map_err(|e| format!("{:?}", e))
                        .map(|ips| {
                            // Las que tienen cómo salir, en el orden de RFC 6724.
                            let candidatas: Vec<DirSocket> = ips.iter().map(|ip| DirSocket::de_ip(*ip, puerto)).collect();
                            match cliente.ordenar_direcciones(&candidatas) {
                                Ok(orden) => orden.iter().map(|c| c.destino.ip).collect(),
                                Err(_) => ips,
                            }
                        });
                    resueltos.tomar().push((nombre, puerto, r));
                    let _ = aviso.activar();
                    0
                }),
            )
            .map_err(|e| format!("HiloCrear: {}", e.nombre()))
        });
        match lanzado {
            Ok(h) => {
                h.desprender();
                self.pedidos[k].resolviendo = true;
            }
            Err(e) => self.nombre_fallido(k, &e),
        }
    }

    fn nombre_fallido(&mut self, k: usize, error: &str) {
        let maximo = (1i64 << self.politica.sondeo_maximo) * SEGUNDO;
        let p = &mut self.pedidos[k];
        p.reintentar = monotonico() + p.espera;
        p.espera = (p.espera * 2).min(maximo);
        self.estado.aviso = format!("no se resolvió «{}»: {}", p.nombre, error);
    }

    fn atender_nombres(&mut self) {
        let _ = self.hay_nombres.desactivar();
        let lista = core::mem::take(&mut *self.resueltos.tomar());
        for (nombre, puerto, resultado) in lista {
            let Some(k) = self.pedidos.iter().position(|p| p.nombre == nombre && p.puerto == puerto) else { continue };
            self.pedidos[k].resolviendo = false;
            match resultado {
                Ok(ips) if !ips.is_empty() => {
                    self.pedidos[k].espera = REINTENTO_NOMBRE;
                    self.poner_fuentes(k, &ips);
                }
                Ok(_) => self.nombre_fallido(k, "ninguna dirección con cómo salir"),
                Err(e) => self.nombre_fallido(k, &e),
            }
        }
    }

    /// Pone las direcciones de un pedido. Las que ya contestaban se conservan.
    fn poner_fuentes(&mut self, k: usize, ips: &[DirIp]) {
        let p = &self.pedidos[k];
        let (nombre, puerto, maximo, origen) = (p.nombre.clone(), p.puerto, usize::from(p.direcciones), p.origen);
        let mut n = 0;
        while n < self.fuentes.len() {
            let f = &self.fuentes[n];
            if f.nombre == nombre && f.destino.puerto == puerto && f.info.alcance == 0 && !ips.contains(&f.destino.ip) {
                self.soltar_pendiente(n);
                self.fuentes.remove(n);
            } else {
                n += 1;
            }
        }
        let mut suyas = self.fuentes.iter().filter(|f| f.nombre == nombre && f.destino.puerto == puerto).count();
        for &ip in ips {
            let destino = DirSocket::de_ip(ip, puerto);
            if suyas >= maximo || self.fuentes.len() >= MAX_SERVIDORES || self.fuentes.iter().any(|f| f.destino == destino) {
                continue;
            }
            suyas += 1;
            let clave = BASE_SOCKET + self.siguiente_clave;
            self.siguiente_clave += 1;
            self.fuentes.push(Fuente {
                clave,
                nombre: nombre.clone(),
                origen,
                destino,
                sondeo: self.politica.sondeo_minimo,
                sondeo_minimo: 0,
                estabilidad: 0,
                rafaga: RAFAGA,
                proximo: monotonico(),
                pendiente: None,
                filtro: Filtro::default(),
                papel: Papel::SinDatos,
                info: InfoServidor::default(),
            });
        }
    }

    /// Consulta ya a todos, con ráfaga.
    fn sincronizar(&mut self) -> u64 {
        let ahora = monotonico();
        let mut n = 0;
        for k in 0..self.fuentes.len() {
            if self.fuentes[k].info.descartado {
                continue;
            }
            // La consulta que esté en vuelo sigue valiendo.
            let f = &mut self.fuentes[k];
            f.rafaga = RAFAGA;
            f.proximo = ahora;
            f.sondeo = self.politica.sondeo_minimo.max(f.sondeo_minimo);
            n += 1;
        }
        for k in 0..self.pedidos.len() {
            if !self.pedidos[k].resolviendo && self.pedidos[k].reintentar != i64::MAX {
                self.pedidos[k].reintentar = ahora;
            }
        }
        self.ronda_hasta = ahora + ESPERA_RONDA;
        n
    }

    // --- Red y energía --------------------------------------------------------------------------

    /// Si el aviso puede haber dado salida a la red.
    fn atender_red(&mut self) {
        let mut cambio = false;
        loop {
            let Some(s) = &self.suscripcion else { return };
            match s.esperar(0) {
                Ok(e) => {
                    cambio |= match e.tipo {
                        evento::INTERFAZ_NUEVA | evento::DIRECCION6 => true,
                        evento::ENLACE | evento::DIRECCION => e.valor != 0,
                        _ => false,
                    }
                }
                Err(red::ErrorRed::Sistema(Error::PlazoVencido | Error::DebeEsperar)) => break,
                Err(e) => {
                    self.avisar(format!("se perdieron los avisos de red: {}", e));
                    let _ = self.puerto.cancelar_espera(CLAVE_RED);
                    self.suscripcion = None;
                    self.estado.escucha_red = false;
                    break;
                }
            }
        }
        let ahora = monotonico();
        if !cambio || ahora < self.red_hasta {
            return;
        }
        self.red_hasta = ahora + ENTRE_AVISOS_DE_RED;
        self.estado.avisos_de_red += 1;
        self.aplicar_origenes();
        for k in 0..self.pedidos.len() {
            if !self.pedidos[k].resolviendo && self.fuentes.iter().all(|f| f.nombre != self.pedidos[k].nombre || f.info.alcance == 0) {
                self.pedidos[k].espera = REINTENTO_NOMBRE;
                self.resolver(k);
            }
        }
        // Solo lo que no estaba contestando: un cambio de red no es motivo para
        // volver a golpear a los servidores que ya contestan.
        for f in &mut self.fuentes {
            if f.info.alcance == 0 && !f.info.descartado && f.pendiente.is_none() {
                f.rafaga = RAFAGA;
                f.proximo = ahora;
                f.sondeo = self.politica.sondeo_minimo.max(f.sondeo_minimo);
            }
        }
    }

    fn atender_energia(&mut self) {
        let Some(o) = &self.energia else { return };
        let mascara = o.leer();
        if mascara & (nv::energia::SUSPENDIENDO | nv::energia::REANUDADO) == 0 {
            return;
        }
        // Lo que se midiera cruzando la suspensión no vale: el monotónico no
        // cuenta lo dormido.
        for k in 0..self.fuentes.len() {
            self.soltar_pendiente(k);
            if mascara & nv::energia::SUSPENDIENDO != 0 {
                self.fuentes[k].proximo = i64::MAX;
            }
        }
        if mascara & nv::energia::SUSPENDIENDO != 0
            && let Some(o) = &self.energia
        {
            o.confirmar();
        }
        if mascara & nv::energia::REANUDADO != 0 {
            self.estado.reanudaciones += 1;
            self.estado.sincronizado = false;
            self.ultima_muestra = 0;
            self.disciplina.reiniciar();
            for f in &mut self.fuentes {
                f.filtro.vaciar();
                f.info.alcance = 0;
                f.info.enviados = 0;
            }
            self.sincronizar();
        }
    }

    // --- Clientes -------------------------------------------------------------------------------

    fn atender_cliente(&mut self, clave: u64) {
        let Some(i) = self.clientes.iter().position(|c| c.0 == clave) else { return };
        match self.clientes[i].1.leer_peticion() {
            Ok(peticion) => {
                let id = peticion.id;
                let mut cuerpo = Escritor::default();
                let resultado = self.resolver_peticion(peticion, &mut cuerpo);
                let (estado, cantidad) = match resultado {
                    Ok(n) => (0i32, n),
                    Err(e) => (-(e as i32), 0),
                };
                let mut s = Escritor::default();
                s.u32(estado as u32);
                s.u32(cantidad);
                s.bytes.extend_from_slice(&cuerpo.bytes);
                if let Err(e) = self.clientes[i].1.responder(id, &s.bytes) {
                    eprintln!("hora: no se pudo responder a un cliente: {} ({:?})", e.nombre(), e);
                }
            }
            Err(Error::DebeEsperar) => {}
            Err(e) => {
                if e != Error::ParCerrado {
                    eprintln!("hora: se suelta a un cliente: {} ({:?})", e.nombre(), e);
                }
                let _ = self.puerto.cancelar_espera(clave);
                self.clientes.remove(i);
            }
        }
    }

    fn info(&self, f: &Fuente, ahora: i64) -> InfoServidor {
        let e = f.filtro.estimar(ahora, self.disciplina.deriva_ppb);
        InfoServidor {
            nombre: f.nombre.clone(),
            direccion: f.destino.to_string(),
            origen: f.origen,
            papel: match f.papel {
                Papel::SinDatos => papel::SIN_DATOS,
                Papel::Falso => papel::FALSO,
                Papel::Apartado => papel::APARTADO,
                Papel::Combinado => papel::COMBINADO,
                Papel::Elegido => papel::ELEGIDO,
            },
            intervalo_s: 1 << f.sondeo,
            desfase_ns: e.map_or(0, |e| e.desfase_mono.saturating_sub(pared().saturating_sub(monotonico()))),
            retardo_ns: e.map_or(0, |e| e.retardo),
            dispersion_ns: e.map_or(0, |e| e.dispersion),
            variacion_ns: e.map_or(0, |e| e.variacion),
            ..f.info.clone()
        }
    }

    fn resolver_peticion(&mut self, peticion: nv::canal::Peticion, salida: &mut Escritor) -> Result<u32, Error> {
        let mut l = Lector(&peticion.datos);
        let (Some(pedida), Some(valor)) = (l.u32(), l.u32()) else { return Err(Error::FormatoInvalido) };
        let mut manijas = peticion.manijas;
        if (pedida == orden::CONECTAR) != (manijas.len() == 1) {
            return Err(Error::ArgumentoInvalido);
        }
        let nombre = core::str::from_utf8(l.0).map_err(|_| Error::ArgumentoInvalido);
        match pedida {
            orden::ESTADO => {
                self.estado.guarda_rtc = self.se_guarda() && !self.fallo_rtc;
                self.estado.escribir(salida);
                Ok(1)
            }
            orden::SERVIDORES => {
                let ahora = monotonico();
                for f in &self.fuentes {
                    self.info(f, ahora).escribir(salida);
                }
                let mut n = self.fuentes.len() as u32;
                // Los pedidos sin ninguna dirección también se ven.
                for p in &self.pedidos {
                    if !self.fuentes.iter().any(|f| f.nombre == p.nombre && f.destino.puerto == p.puerto) {
                        InfoServidor { nombre: p.nombre.clone(), origen: p.origen, ..InfoServidor::default() }.escribir(salida);
                        n += 1;
                    }
                }
                Ok(n)
            }
            orden::AGREGAR => {
                self.agregar_pedido(nombre?, valor as u16, (valor >> 16) as u16, origen::USUARIO)?;
                Ok(0)
            }
            orden::QUITAR => {
                let nombre = nombre?;
                let k = self.pedidos.iter().position(|p| p.nombre == nombre && u32::from(p.puerto) == valor).ok_or(Error::NoEncontrado)?;
                self.quitar_pedido(k);
                Ok(0)
            }
            orden::SINCRONIZAR => Ok(self.sincronizar() as u32),
            orden::POLITICA => {
                self.politica.escribir(salida);
                Ok(1)
            }
            orden::FIJAR_POLITICA => {
                let nueva = Politica::leer(&mut l).filter(Politica::valida).ok_or(Error::ArgumentoInvalido)?;
                // Al dejar de disciplinar se quita la corrección antes de cambiar de modo.
                if nueva.modo == modo::OBSERVAR && self.politica.modo != modo::OBSERVAR {
                    self.fin_de_fase = i64::MAX;
                    self.politica.modo = modo::OBSERVAR;
                    self.poner_ajuste(0);
                }
                self.politica = nueva;
                for f in &mut self.fuentes {
                    f.sondeo = f.sondeo.clamp(nueva.sondeo_minimo.max(f.sondeo_minimo), nueva.sondeo_maximo.max(f.sondeo_minimo));
                }
                self.aplicar_origenes();
                Ok(0)
            }
            orden::CONECTAR => {
                let recibida = manijas.remove(0);
                if recibida.tipo != Some(TipoObjeto::Canal) {
                    return Err(Error::TipoIncorrecto);
                }
                if self.clientes.len() >= MAX_CLIENTES {
                    return Err(Error::SinRecursos);
                }
                self.agregar_cliente(Canal::desde_manija(recibida.manija))?;
                Ok(0)
            }
            _ => Err(Error::NoSoportado),
        }
    }
}
