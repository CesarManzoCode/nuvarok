//! Los controladores de aparato que corren en otro proceso: el lado del
//! servicio de `controlador::remoto::usb`, donde está el protocolo.
//!
//! Todo corre en el hilo del servicio. Las transferencias se leen del tablero
//! en `servir_remotos`; las órdenes, del canal, en `atender_cliente`. Nada de lo
//! que manda un cliente se cree: ni los índices, ni los largos, ni los puntos.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use administrador::Testigo;
use biblioteca::canal::{ManijaRecibida, Peticion};
use biblioteca::interfaz::{TipoObjeto, mapeo, modo_espera, senales};
use biblioteca::tiempo::Instante;
use biblioteca::{Canal, Error, Manija, Puerto};
use controlador::buses::usb::{Interfaz, TipoPunto};
use controlador::familias::usb::{Datos, Fin, Modo, PuntoNuevo, Terminada};
use controlador::pci::Tramo;
use controlador::pci::dma::Fijada;
use controlador::remoto::usb::{
    BYTES_PAQUETE, Entrada, Ficha, LUGARES, Mapa, SIN_ZONA, Salida, Tablero, clase, codigo_causa, orden, paquete_a_bytes, paquetes_de, paquetes_en,
};
use controlador::{Causa, Con, Fallo};

use super::{Controlador, Destino, PLAZO_CONTROL, pausa_us};
use crate::descriptores::{SolicitudControl, caracteristica, solicitud, tipo_solicitud};

/// Las claves de los canales de las funciones y de sus clientes, en el puerto
/// del servicio: el índice del controlador y un número.
pub const BASE_CLAVE_REMOTA: u64 = 1 << 41;

pub(super) fn clave_remota(indice: usize, numero: u32) -> u64 {
    BASE_CLAVE_REMOTA | (indice as u64 & 0xff) << 32 | u64::from(numero)
}

/// Memoria fijada de un cliente como mucho, y en cuántas zonas.
const MAX_MEMORIA: usize = 32 * 1024 * 1024;
const MAX_ZONAS: usize = 16;
/// Avisos distintos de un cliente: los de un controlador y el de sus llamadas.
const MAX_AVISOS: usize = 257;
const PAGINA: usize = 4096;

struct Zona {
    mapa: Mapa,
    /// `None` si el controlador no la alcanza: se copia.
    fijada: Option<Fijada>,
}

/// Quien tiene una función.
pub struct ClienteRemoto {
    ranura: u8,
    canal: Canal,
    tablero: Tablero,
    /// Los índices propios de los anillos.
    pedidos: u32,
    terminadas: u32,
    zonas: Vec<Zona>,
    avisos: Vec<(Puerto, u64)>,
    /// Lo que está en el controlador, por el número que le puso el cliente.
    vivos: BTreeMap<u64, Entrada>,
    /// Lo que todavía no cupo, en orden.
    espera: VecDeque<Entrada>,
    /// Por qué falló cada una, hasta que lo pregunte.
    textos: BTreeMap<u64, String>,
    /// Avisos que no cupieron en su puerto.
    por_avisar: VecDeque<(u32, u64)>,
    /// Dijo que no usa el aparato hasta despertar.
    quieto: bool,
    /// Rompió el protocolo: se le cierra.
    roto: Option<&'static str>,
    /// Se suelta el último: el aparato vuelve a estar libre.
    _testigo: Testigo,
}

impl ClienteRemoto {
    /// Una transferencia terminó: queda en el tablero y se avisa.
    fn terminar(&mut self, e: &Entrada, r: Result<(usize, u32), Fallo>) {
        let mut s = Salida { id: e.id, ..Salida::default() };
        match r {
            Ok((largo, trama)) => {
                s.largo = largo as u32;
                s.trama = trama;
            }
            Err(f) => {
                (s.causa, s.error) = codigo_causa(f.causa);
                self.textos.insert(e.id, f.texto);
                if self.textos.len() > LUGARES as usize {
                    self.textos.pop_first();
                }
            }
        }
        if !self.tablero.poner_terminada(&mut self.terminadas, s) {
            self.roto = Some("dejó sin recoger más transferencias de las que caben");
            return;
        }
        self.por_avisar.push_back((e.aviso, e.id));
        self.avisar();
    }

    /// Manda los avisos que falten, en orden.
    fn avisar(&mut self) {
        while let Some(&(aviso, id)) = self.por_avisar.front() {
            if let Some((puerto, clave)) = self.avisos.get(aviso as usize) {
                match puerto.encolar_usuario(*clave, [id, 0, 0, 0]) {
                    // El puerto está lleno: se vuelve a intentar.
                    Err(Error::DebeEsperar | Error::SinRecursos) => return,
                    // Lo cerró: ya no le interesa.
                    _ => {}
                }
            }
            self.por_avisar.pop_front();
        }
    }

    fn cancelada(&mut self, e: &Entrada) {
        self.terminar(e, Err(Fallo::nuevo(Causa::Suspendido, "la transferencia se canceló")));
    }

    /// Lo que pidió y no llegó al controlador, junto en `espera`.
    fn leer_tablero(&mut self) -> bool {
        let antes = self.espera.len();
        while self.espera.len() < LUGARES as usize
            && let Some(e) = self.tablero.sacar_pedido(&mut self.pedidos)
        {
            self.espera.push_back(e);
        }
        self.espera.len() != antes
    }

    /// Termina lo que espera en un punto (`None`: en todos).
    fn cancelar_espera(&mut self, punto: Option<u8>) {
        self.leer_tablero();
        for e in core::mem::take(&mut self.espera) {
            if punto.is_none_or(|p| p == e.punto) {
                self.cancelada(&e);
            } else {
                self.espera.push_back(e);
            }
        }
    }

    /// El aparato ya no está: todo le termina y lo sabe.
    pub(super) fn ausente(&mut self) {
        self.leer_tablero();
        self.tablero.marcar_ausente();
        let vivos = core::mem::take(&mut self.vivos).into_values();
        let todos: Vec<Entrada> = vivos.chain(core::mem::take(&mut self.espera)).collect();
        for e in todos {
            self.terminar(&e, Err(Fallo::ausente("el aparato USB")));
        }
    }

    /// Dónde está lo de una entrada: su zona, si cabe de verdad en ella.
    fn zona(&self, e: &Entrada) -> Result<&Zona, Fallo> {
        let largo = e.largo as usize;
        let total = if e.paquetes == 0 { largo } else { paquetes_en(largo).saturating_add(e.paquetes as usize * BYTES_PAQUETE) };
        let z = self.zonas.get(e.zona as usize).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la transferencia no dice en qué memoria está"))?;
        let desde = e.desplazamiento as usize;
        if desde % PAGINA != 0 || desde.checked_add(total).is_none_or(|fin| fin > z.mapa.largo()) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} bytes en {} no caben en la memoria de la función", total, desde)));
        }
        Ok(z)
    }
}

/// Los tramos de una parte de memoria fijada, que empieza en una página.
fn tramos_de(todos: &[Tramo], mut desde: usize, largo: usize) -> Vec<Tramo> {
    let mut falta = largo.next_multiple_of(PAGINA);
    let mut lista = Vec::new();
    for t in todos {
        if falta == 0 {
            break;
        }
        if desde >= t.largo {
            desde -= t.largo;
            continue;
        }
        let toma = (t.largo - desde).min(falta);
        lista.push(Tramo { bus: t.bus + desde as u64, largo: toma });
        falta -= toma;
        desde = 0;
    }
    lista
}

/// El fallo de una transferencia que terminó mal.
fn fallo_de_fin(fin: Fin, codigo: u32, punto: u8) -> Fallo {
    let causa = if fin == Fin::Rechazo { Causa::Rechazado } else { Causa::Protocolo };
    Fallo::nuevo(causa, format!("el punto {:#04x}: {} (código {})", punto, fin.texto(), codigo))
}

/// Lo que se le contesta a una orden.
type Respuesta = Result<(Vec<u8>, Vec<Manija>), Fallo>;

fn nada() -> Respuesta {
    Ok((Vec::new(), Vec::new()))
}

fn numero(p: &[u8], cual: usize) -> Result<u32, Fallo> {
    let b = p.get(cual * 4..).and_then(|b| b.first_chunk::<4>());
    b.map(|b| u32::from_le_bytes(*b)).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "a la orden le faltan datos"))
}

fn numero_u8(p: &[u8], cual: usize) -> Result<u8, Fallo> {
    u8::try_from(numero(p, cual)?).map_err(|_| Fallo::nuevo(Causa::Argumento, "un número de más de un byte"))
}

fn tomar_manija(manijas: Vec<ManijaRecibida>, tipo: TipoObjeto) -> Result<Manija, Fallo> {
    let m = manijas.into_iter().find(|m| m.tipo == Some(tipo));
    m.map(|m| m.manija).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "a la orden le falta su manija"))
}

impl Controlador {
    pub(super) fn numero_remoto(&mut self) -> u32 {
        self.siguiente_remoto = self.siguiente_remoto.wrapping_add(1);
        self.siguiente_remoto
    }

    /// Llegó algo por un canal de `BASE_CLAVE_REMOTA`.
    pub fn senal_remota(&mut self, numero: u32) {
        if self.clientes.contains_key(&numero) {
            self.atender_cliente(numero);
        } else if let Some((ranura, indice)) = self.funcion_de_clave(numero) {
            while let Some(a) = self.leer_apertura(ranura, indice) {
                if let Err(f) = self.abrir_cliente(ranura, indice, a) {
                    crate::error!("{} ranura {}: dar una función a su controlador: {}", self.nombre, ranura, f);
                }
            }
        }
    }

    /// Los clientes ya dijeron que no usan sus aparatos (al suspender el sistema).
    pub fn clientes_quietos(&self) -> bool {
        self.clientes.values().all(|c| c.quieto)
    }

    fn abrir_cliente(&mut self, ranura: u8, indice: usize, a: administrador::Apertura) -> Result<(), Fallo> {
        let tablero = Tablero::crear()?;
        let n = self.numero_remoto();
        self.puerto_servicio
            .observar(&a.canal, clave_remota(self.indice, n), senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
            .con("ObjetoEsperarAsincrono del canal de un controlador")?;
        let f = self.en_ranura_mut(ranura)?.funciones.get_mut(indice).ok_or_else(|| Fallo::ausente("la función"))?;
        f.cliente = Some(n);
        self.clientes.insert(
            n,
            ClienteRemoto {
                ranura,
                canal: a.canal,
                tablero,
                pedidos: 0,
                terminadas: 0,
                zonas: Vec::new(),
                avisos: Vec::new(),
                vivos: BTreeMap::new(),
                espera: VecDeque::new(),
                textos: BTreeMap::new(),
                por_avisar: VecDeque::new(),
                quieto: false,
                roto: None,
                _testigo: a.testigo,
            },
        );
        crate::nota!("{} ranura {}: una función la atiende otro servicio (cliente {})", self.nombre, ranura, n);
        Ok(())
    }

    /// Un cliente se fue, o se lo echa: sus puntos se cierran y su función queda
    /// como recién publicada.
    fn soltar_cliente(&mut self, n: u32, motivo: &str) {
        let Some(c) = self.clientes.get(&n) else { return };
        let ranura = c.ranura;
        self.dejar_de_mirar(n);
        crate::nota!("{} ranura {}: el cliente {} dejó su función ({})", self.nombre, ranura, n, motivo);
        let r = self.limpiar_funcion(ranura, n);
        let Some(c) = self.clientes.remove(&n) else { return };
        if let Err(f) = r
            && self.muerto.is_none()
            && self.en_ranura(ranura).is_ok()
        {
            // El controlador podría seguir usando su memoria: no se devuelve.
            crate::error!("{} ranura {}: cerrar lo del cliente {}: {}", self.nombre, ranura, n, f);
            c.zonas.into_iter().for_each(core::mem::forget);
        }
        self.devolver(ranura, n);
    }

    fn limpiar_funcion(&mut self, ranura: u8, n: u32) -> Result<(), Fallo> {
        if self.en_ranura(ranura)?.dormido {
            self.reanudar_aparato(ranura)?;
        }
        if self.control_en_curso(ranura) == Some(n) {
            self.cancelar(ranura, 0)?;
        }
        let interfaces = self.funcion_mut(ranura, n)?.interfaces.clone();
        let cerrar = self.abiertos(ranura, &interfaces);
        self.abrir(ranura, &cerrar, &[])?;
        for i in interfaces {
            if self.en_ranura(ranura)?.alternas.contains_key(&i)
                && let Err(e) = self.fijar_interfaz(ranura, i, 0)
            {
                crate::nota!("{} ranura {}: {}", self.nombre, ranura, e);
            }
        }
        Ok(())
    }

    /// La alternativa puesta de una interfaz.
    fn alterna_de(&self, ranura: u8, interfaz: u8) -> u8 {
        self.en_ranura(ranura).ok().and_then(|d| d.alternas.get(&interfaz).copied()).unwrap_or(0)
    }

    /// Los puntos que declaran esas interfaces en su alternativa de ahora.
    fn puntos_puestos(&self, ranura: u8, interfaces: &[u8]) -> Vec<PuntoNuevo> {
        let Ok(d) = self.en_ranura(ranura) else { return Vec::new() };
        let Some(cfg) = &d.config else { return Vec::new() };
        let puestas = interfaces.iter().filter_map(|&n| cfg.interfaz(n, self.alterna_de(ranura, n)));
        puestas.flat_map(|i| self.puntos_de(ranura, i)).collect()
    }

    /// De esos, los que están abiertos.
    fn abiertos(&self, ranura: u8, interfaces: &[u8]) -> Vec<u8> {
        let Ok(d) = self.en_ranura(ranura) else { return Vec::new() };
        let puntos = self.puntos_puestos(ranura, interfaces);
        puntos.iter().map(|p| p.punto.direccion).filter(|p| d.puntos.contains_key(p)).collect()
    }

    /// Abre los que falten.
    fn abrir_puestos(&mut self, ranura: u8, interfaces: &[u8]) -> Result<(), Fallo> {
        let abiertos = self.abiertos(ranura, interfaces);
        let mut faltan = self.puntos_puestos(ranura, interfaces);
        faltan.retain(|p| !abiertos.contains(&p.punto.direccion));
        self.quitar_ahorro_si_periodicos(ranura, &faltan);
        Ok(self.abrir(ranura, &[], &faltan)?)
    }

    fn quitar_ahorro_si_periodicos(&mut self, ranura: u8, puntos: &[PuntoNuevo]) {
        if puntos.iter().any(|p| matches!(p.punto.tipo, TipoPunto::Isocrono | TipoPunto::Interrupcion)) {
            self.quitar_ahorro(ranura);
        }
    }

    // --- Transferencias ----------------------------------------------------------------

    /// Encola lo que pidieron los clientes. `true` si hizo algo.
    pub(super) fn servir_remotos(&mut self) -> bool {
        if self.clientes.is_empty() {
            return false;
        }
        let numeros: Vec<u32> = self.clientes.keys().copied().collect();
        let mut hubo = false;
        for n in numeros {
            hubo |= self.servir_cliente(n);
        }
        hubo
    }

    fn servir_cliente(&mut self, n: u32) -> bool {
        let mut hubo = false;
        loop {
            let Some(c) = self.clientes.get_mut(&n) else { return hubo };
            if let Some(motivo) = c.roto {
                crate::error!("{} ranura {}: el cliente {} {}: se le quita la función", self.nombre, c.ranura, n, motivo);
                self.soltar_cliente(n, "rompió el protocolo");
                return true;
            }
            c.avisar();
            if c.leer_tablero() {
                c.quieto = false;
            }
            let ranura = c.ranura;
            let mut llenos: Vec<u8> = Vec::new();
            for e in core::mem::take(&mut c.espera) {
                // Lo de un punto sale en orden: detrás de uno que no cupo, ninguno.
                let r = if llenos.contains(&e.punto) { Ok(false) } else { self.encolar_remota(n, ranura, &e) };
                let Some(c) = self.clientes.get_mut(&n) else { return true };
                match r {
                    Ok(true) => hubo = true,
                    Ok(false) => {
                        llenos.push(e.punto);
                        c.espera.push_back(e);
                    }
                    Err(f) => {
                        hubo = true;
                        c.terminar(&e, Err(f));
                    }
                }
            }
            let Some(c) = self.clientes.get(&n) else { return hubo };
            // Con la espera llena hay que hacer lugar antes de leer más.
            if c.espera.len() >= LUGARES as usize || c.tablero.dormir(c.pedidos) {
                return hubo;
            }
        }
    }

    /// `false` si ahora no cabe: se vuelve a intentar.
    fn encolar_remota(&mut self, n: u32, ranura: u8, e: &Entrada) -> Result<bool, Fallo> {
        let malo = |texto: String| Err(Fallo::nuevo(Causa::Argumento, texto));
        if let Some(motivo) = &self.muerto {
            return Err(Fallo::ausente(motivo));
        }
        if self.en_ranura(ranura)?.dormido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el aparato está suspendido"));
        }
        let c = self.clientes.get(&n).ok_or_else(|| Fallo::ausente("el cliente"))?;
        if c.vivos.contains_key(&e.id) || c.avisos.get(e.aviso as usize).is_none() {
            return malo(format!("la transferencia {} repite su número o avisa a nadie", e.id));
        }
        let largo = e.largo as usize;
        if largo > self.capacidades.max_transferencia || e.paquetes as usize > self.capacidades.max_paquetes {
            return malo(format!("{} bytes en {} paquetes: más de lo que admite el controlador", largo, e.paquetes));
        }
        let con_zona = e.zona != SIN_ZONA;
        if !con_zona && (largo != 0 || e.paquetes != 0) {
            return malo(format!("{} bytes sin memoria", largo));
        }
        let (mut tramos, mut copia, mut largos) = (Vec::new(), Vec::new(), Vec::new());
        let mut entran = e.punto & 0x80 != 0;
        if e.punto == 0 {
            let s = e.setup;
            entran = s[0] & 0x80 != 0;
            if e.clase != clase::CONTROL || usize::from(u16::from_le_bytes([s[6], s[7]])) != largo {
                return malo(String::from("una transferencia de control mal armada"));
            }
            // Lo que cambia la configuración pasa por sus órdenes, para que el
            // controlador se entere.
            if s[0] & 0x60 == 0 && matches!(s[1], solicitud::FIJAR_DIRECCION | solicitud::FIJAR_CONFIGURACION | solicitud::FIJAR_INTERFAZ) {
                return malo(format!("la solicitud estándar {} no se manda así: `configurar` o `alternar`", s[1]));
            }
            if self.control_en_curso(ranura).is_some() {
                return Ok(false);
            }
        } else {
            let interfaces = self.funcion_mut(ranura, n)?.interfaces.clone();
            if !self.abiertos(ranura, &interfaces).contains(&e.punto) {
                return malo(format!("el punto {:#04x} no es de esta función o no está abierto", e.punto));
            }
            let isocrono = self.punto_mut(ranura, e.punto).is_some_and(|p| p.nuevo.punto.tipo == TipoPunto::Isocrono);
            if e.clase == clase::CONTROL || isocrono != (e.clase == clase::ISOCRONA) || isocrono != (e.paquetes != 0) {
                return malo(format!("el punto {:#04x} no hace esa clase de transferencia", e.punto));
            }
        }
        // El punto puede seguir detenido por un error que ya se sabe.
        self.recuperar_si_toca(ranura, e.punto);
        let c = self.clientes.get(&n).ok_or_else(|| Fallo::ausente("el cliente"))?;
        if con_zona {
            let z = c.zona(e)?;
            let desde = e.desplazamiento as usize;
            if e.paquetes != 0 {
                let crudos = z.mapa.bytes(desde + paquetes_en(largo), e.paquetes as usize * BYTES_PAQUETE)?;
                largos = paquetes_de(&crudos).iter().map(|p| p.largo).collect();
                if largos.iter().try_fold(0u32, |t, l| t.checked_add(*l)) != Some(e.largo) {
                    return malo(String::from("los paquetes isócronos no suman el largo"));
                }
            }
            match &z.fijada {
                Some(f) if e.punto != 0 => tramos = tramos_de(f.tramos(), desde, largo),
                _ if !entran => copia = z.mapa.bytes(desde, largo)?,
                _ => {}
            }
        }
        let datos = match (largo, entran) {
            (0, _) => Datos::Nada,
            _ if !tramos.is_empty() => Datos::Fijados { tramos: &tramos, largo, entran },
            (_, true) => Datos::Entran(largo),
            (_, false) => Datos::Salen(&copia),
        };
        let modo = match e.clase {
            clase::CONTROL => Modo::Control(e.setup),
            clase::ISOCRONA => Modo::Isocrona { paquetes: &largos, trama: None },
            _ => Modo::Normal { vacio: e.vacio != 0, corriente: e.corriente.min(u32::from(u16::MAX)) as u16 },
        };
        let hay_otras = !self.pendientes.is_empty();
        match self.encolar(ranura, e.punto, modo, datos, Destino::Remota { cliente: n, id: e.id, ranura, punto: e.punto }) {
            Ok(_) => {
                if let Some(c) = self.clientes.get_mut(&n) {
                    c.vivos.insert(e.id, *e);
                }
                Ok(true)
            }
            // Cuando termine algo habrá lugar.
            Err(f) if f.causa == Causa::Lleno && hay_otras => Ok(false),
            Err(f) => Err(f),
        }
    }

    /// Terminó una transferencia de un cliente.
    pub(super) fn termino_remota(&mut self, cliente: u32, id: u64, t: Terminada) {
        let Some(c) = self.clientes.get_mut(&cliente) else { return };
        let Some(e) = c.vivos.remove(&id) else { return };
        // Los errores de una isócrona van en cada paquete.
        let r = if t.fin.bien() || e.paquetes != 0 {
            c.dejar(&e, &t).map(|()| (t.largo, t.trama))
        } else {
            Err(fallo_de_fin(t.fin, t.codigo, e.punto))
        };
        c.terminar(&e, r);
    }

    /// Se vació un punto con algo de un cliente encolado.
    pub(super) fn cancelada_remota(&mut self, cliente: u32, id: u64) {
        if let Some(c) = self.clientes.get_mut(&cliente)
            && let Some(e) = c.vivos.remove(&id)
        {
            c.cancelada(&e);
        }
    }

    /// Quién tiene una transferencia de control en curso en el aparato.
    fn control_en_curso(&self, ranura: u8) -> Option<u32> {
        self.pendientes.values().find_map(|d| match d {
            Destino::Remota { cliente, ranura: r, punto: 0, .. } if *r == ranura => Some(*cliente),
            _ => None,
        })
    }

    /// El endpoint 0 es de todos: antes de usarlo el servicio, termina la que
    /// tenga ahí un cliente.
    pub(super) fn esperar_control_remoto(&mut self, ranura: u8) {
        let limite = Instante::ahora().mas(PLAZO_CONTROL);
        while self.control_en_curso(ranura).is_some() && self.muerto.is_none() {
            if limite.vencido() {
                self.vaciar_control(ranura, Fin::Transaccion);
                break;
            }
            pausa_us(100);
            self.juntar();
        }
        self.recuperar_si_toca(ranura, 0);
    }

    // --- Órdenes -----------------------------------------------------------------------

    fn atender_cliente(&mut self, n: u32) {
        loop {
            let Some(c) = self.clientes.get_mut(&n) else { return };
            let p = match c.canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => return self.soltar_cliente(n, "cerró"),
                Err(e) => return self.soltar_cliente(n, e.nombre()),
            };
            let Ok(que) = numero(&p.datos, 0) else { continue };
            c.quieto = que == orden::QUIETO;
            // El timbre y lo de estar quieto no se contestan: `servir` mira el
            // tablero después de esto.
            if p.id == 0 {
                continue;
            }
            let Peticion { id, datos, manijas } = p;
            let ranura = c.ranura;
            let r = self.ejecutar(n, ranura, que, datos.get(4..).unwrap_or_default(), manijas);
            // Al reiniciarlo pudo irse; cerrado su canal, ya lo sabe.
            let Some(c) = self.clientes.get(&n) else { return };
            let (causa, error, cuerpo, manijas) = match r {
                Ok((datos, manijas)) => (0, 0, datos, manijas),
                Err(f) => {
                    let (causa, error) = codigo_causa(f.causa);
                    (causa, error, f.texto.into_bytes(), Vec::new())
                }
            };
            let mut bytes = Vec::with_capacity(8 + cuerpo.len());
            bytes.extend_from_slice(&causa.to_le_bytes());
            bytes.extend_from_slice(&error.to_le_bytes());
            bytes.extend_from_slice(&cuerpo);
            if let Err(x) = c.canal.responder_con_manijas(id, &bytes, manijas) {
                crate::nota!("{} ranura {}: contestar al cliente {}: {} ({:?})", self.nombre, ranura, n, x.error.nombre(), x.error);
            }
        }
    }

    fn cliente_mut(&mut self, n: u32) -> Result<&mut ClienteRemoto, Fallo> {
        self.clientes.get_mut(&n).ok_or_else(|| Fallo::ausente("el cliente"))
    }

    fn ejecutar(&mut self, n: u32, ranura: u8, que: u32, p: &[u8], manijas: Vec<ManijaRecibida>) -> Respuesta {
        if let Some(motivo) = &self.muerto {
            return Err(Fallo::ausente(motivo));
        }
        // Todo lo que habla con el aparato lo necesita despierto.
        if self.en_ranura(ranura)?.dormido && matches!(que, orden::PRESENTAR | orden::TOMAR..=orden::CONFIGURAR | orden::DESPEJAR | orden::REINICIAR) {
            self.reanudar_aparato(ranura)?;
        }
        match que {
            orden::PRESENTAR => {
                let interfaces = self.funcion_mut(ranura, n)?.interfaces.clone();
                self.abrir_puestos(ranura, &interfaces)?;
                let (datos, mut manijas) = self.ficha(ranura, n)?;
                let tablero = self.cliente_mut(n)?.tablero.memoria();
                manijas.push(tablero.duplicar_igual().con("ManijaDuplicar del tablero")?);
                Ok((datos, manijas))
            }
            orden::TOMAR => {
                let i = numero_u8(p, 0)?;
                self.prestar(ranura, n, i)?;
                let interfaces = self.funcion_mut(ranura, n)?.interfaces.clone();
                self.abrir_puestos(ranura, &interfaces)?;
                self.ficha(ranura, n)
            }
            orden::ALTERNAR => {
                let (i, a) = (numero_u8(p, 0)?, numero_u8(p, 1)?);
                self.alternar(ranura, n, i, a)
            }
            orden::CONFIGURAR => {
                let valor = numero_u8(p, 0)?;
                self.cliente_mut(n)?.cancelar_espera(None);
                self.reconfigurar(ranura, n, valor)?;
                self.ficha(ranura, n)
            }
            orden::ZONA => self.agregar_zona(n, numero(p, 0)? as usize),
            orden::AVISO => {
                let clave = u64::from(numero(p, 0)?) | u64::from(numero(p, 1)?) << 32;
                let puerto = Puerto::desde_manija(tomar_manija(manijas, TipoObjeto::Puerto)?);
                let c = self.cliente_mut(n)?;
                if c.avisos.len() >= MAX_AVISOS {
                    return Err(Fallo::nuevo(Causa::Lleno, "demasiados avisos distintos"));
                }
                c.avisos.push((puerto, clave));
                Ok((((c.avisos.len() - 1) as u32).to_le_bytes().to_vec(), Vec::new()))
            }
            orden::CANCELAR => {
                let punto = self.punto_de_orden(ranura, n, p)?;
                self.cancelar_de(ranura, n, punto)?;
                nada()
            }
            orden::DESPEJAR => {
                let punto = self.punto_de_orden(ranura, n, p)?;
                self.cancelar_de(ranura, n, punto)?;
                if punto != 0 {
                    let tipo_s = tipo_solicitud::SALIDA | tipo_solicitud::ENDPOINT;
                    let s = SolicitudControl::nueva(tipo_s, solicitud::BORRAR_CARACTERISTICA, caracteristica::PUNTO_DETENIDO, u16::from(punto));
                    self.control(ranura, s, &[], 0)?;
                    self.reiniciar_secuencia(ranura, punto)?;
                }
                nada()
            }
            orden::CORRIENTES => {
                let cuantas = numero(p, 0)?.min(u32::from(self.capacidades.corrientes)) as u16;
                let puntos = p.get(4..).unwrap_or_default();
                for punto in puntos {
                    self.punto_de_orden(ranura, n, &u32::from(*punto).to_le_bytes())?;
                    self.cancelar_de(ranura, n, *punto)?;
                }
                let dio = self.anfitrion.abrir_corrientes(ranura, puntos, cuantas)?;
                Ok((u32::from(dio).to_le_bytes().to_vec(), Vec::new()))
            }
            orden::TRAMA => Ok((self.anfitrion.trama()?.to_le_bytes().to_vec(), Vec::new())),
            orden::REINICIAR => {
                for c in self.clientes.values_mut().filter(|c| c.ranura == ranura) {
                    c.cancelar_espera(None);
                }
                self.reiniciar_aparato(ranura)?;
                nada()
            }
            orden::SUSPENDER => {
                self.pedir_suspender(ranura, n, numero(p, 0)? != 0)?;
                nada()
            }
            orden::REANUDAR => {
                self.reanudar_aparato(ranura)?;
                nada()
            }
            orden::TEXTO => {
                let id = u64::from(numero(p, 0)?) | u64::from(numero(p, 1)?) << 32;
                let texto = self.cliente_mut(n)?.textos.remove(&id);
                Ok((texto.unwrap_or_else(|| String::from("la causa ya no se guarda")).into_bytes(), Vec::new()))
            }
            _ => Err(Fallo::nuevo(Causa::NoSoportado, format!("la orden {} no existe", que))),
        }
    }

    /// El punto de una orden, si es de la función del cliente (o el 0).
    fn punto_de_orden(&mut self, ranura: u8, n: u32, p: &[u8]) -> Result<u8, Fallo> {
        let punto = numero_u8(p, 0)?;
        let interfaces = self.funcion_mut(ranura, n)?.interfaces.clone();
        if punto == 0 || self.abiertos(ranura, &interfaces).contains(&punto) {
            return Ok(punto);
        }
        Err(Fallo::nuevo(Causa::Argumento, format!("el punto {:#04x} no es de esta función o no está abierto", punto)))
    }

    /// Todo lo de un cliente en un punto termina.
    fn cancelar_de(&mut self, ranura: u8, n: u32, punto: u8) -> Result<(), Fallo> {
        self.cliente_mut(n)?.cancelar_espera(Some(punto));
        // El endpoint 0 es compartido: solo se vacía si lo que tiene es suyo.
        if punto != 0 || self.control_en_curso(ranura) == Some(n) {
            self.cancelar(ranura, punto)?;
        }
        Ok(())
    }

    fn alternar(&mut self, ranura: u8, n: u32, interfaz: u8, alternativa: u8) -> Respuesta {
        if !self.funcion_mut(ranura, n)?.interfaces.contains(&interfaz) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no es de esta función", interfaz)));
        }
        let d = self.en_ranura(ranura)?;
        let cfg = d.config.as_ref().ok_or_else(|| Fallo::ausente("la configuración"))?;
        let Some(i) = cfg.interfaz(interfaz, alternativa) else {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la interfaz {} no tiene la alternativa {}", interfaz, alternativa)));
        };
        let nuevos = self.puntos_de(ranura, i);
        // Con una sola, pedirla solo sirve para empezar de cero, y hay aparatos
        // que la rechazan o se cuelgan (USB 2.0, 9.4.10).
        let unica = cfg.interfaces.iter().filter(|x| x.numero == interfaz).count() == 1;
        let callar = unica && d.particular.sin_alternar;
        let viejos: Vec<PuntoNuevo> = {
            let abiertos = self.abiertos(ranura, &[interfaz]);
            let mut v = self.puntos_puestos(ranura, &[interfaz]);
            v.retain(|p| abiertos.contains(&p.punto.direccion));
            v
        };
        let direcciones = |v: &[PuntoNuevo]| v.iter().map(|p| p.punto.direccion).collect::<Vec<u8>>();
        for p in direcciones(&viejos) {
            self.cancelar_de(ranura, n, p)?;
        }
        self.quitar_ahorro_si_periodicos(ranura, &nuevos);
        self.abrir(ranura, &direcciones(&viejos), &nuevos)?;
        if callar {
            return nada();
        }
        match self.fijar_interfaz(ranura, interfaz, alternativa) {
            Ok(()) => nada(),
            Err(e) if unica && e.es_rechazo() => nada(),
            Err(e) => {
                // Sigue en la de antes.
                self.abrir(ranura, &direcciones(&nuevos), &viejos)?;
                Err(e.into())
            }
        }
    }

    fn agregar_zona(&mut self, n: u32, largo: usize) -> Respuesta {
        let c = self.cliente_mut(n)?;
        let total: usize = c.zonas.iter().map(|z| z.mapa.largo()).sum();
        if largo == 0 || c.zonas.len() >= MAX_ZONAS || total.saturating_add(largo) > MAX_MEMORIA {
            return Err(Fallo::nuevo(Causa::Lleno, format!("{} bytes más de memoria para transferencias; ya hay {} en {} zonas", largo, total, c.zonas.len())));
        }
        let mapa = Mapa::crear(largo)?;
        let fijada = if self.capacidades.fijados {
            match self.anfitrion.dma().fijar(mapa.memoria(), 0, mapa.largo(), mapeo::LEER | mapeo::ESCRIBIR) {
                Ok(f) => Some(f),
                Err(f) => {
                    crate::nota!("{}: fijar memoria de un cliente (se copiará): {}", self.nombre, f);
                    None
                }
            }
        } else {
            None
        };
        let copia = mapa.memoria().duplicar_igual().con("ManijaDuplicar de una zona")?;
        let c = self.cliente_mut(n)?;
        c.zonas.push(Zona { mapa, fijada });
        Ok((((c.zonas.len() - 1) as u32).to_le_bytes().to_vec(), Vec::from([copia])))
    }

    /// La ficha de la función, en su memoria: `[largo]` y la manija.
    fn ficha(&mut self, ranura: u8, n: u32) -> Respuesta {
        let numeros = self.funcion_mut(ranura, n)?.interfaces.clone();
        let d = self.en_ranura(ranura)?;
        let i_serie = d.desc.i_serie;
        if d.serie.is_none() {
            let serie = self.leer_cadena(ranura, i_serie).unwrap_or_default();
            self.en_ranura_mut(ranura)?.serie = Some(serie);
        }
        let d = self.en_ranura(ranura)?;
        let cfg = d.config.as_ref().ok_or_else(|| Fallo::ausente("la configuración"))?;
        let mut interfaces = Vec::new();
        let mut nombres = Vec::new();
        for i in numeros.iter().flat_map(|n| cfg.interfaces.iter().filter(move |i| i.numero == *n)) {
            nombres.push(i.i_interfaz);
            interfaces.push(Interfaz {
                numero: i.numero,
                alternativa: i.alterna,
                clase: i.clase,
                subclase: i.subclase,
                protocolo: i.protocolo,
                nombre: String::new(),
                puntos: self.puntos_de(ranura, i).iter().map(|p| p.punto).collect(),
                extra: i.extras.concat(),
            });
        }
        let mut f = Ficha {
            fabricante: d.info.fabricante,
            producto: d.info.producto,
            version: d.info.bcd_dispositivo,
            velocidad: d.enlace.velocidad,
            textos: [d.info.cadena_fabricante.clone(), d.info.cadena_producto.clone(), d.serie.clone().unwrap_or_default()],
            ruta: self.ruta_de(d, numeros.first().copied().unwrap_or(0)),
            aparato: d.crudo.clone(),
            configuracion: cfg.crudo.clone(),
            interfaces,
            max_transferencia: self.capacidades.max_transferencia.min(u32::MAX as usize) as u32,
            max_paquetes: self.capacidades.max_paquetes.min(u32::MAX as usize) as u32,
        };
        // Las alternativas suelen compartir texto.
        let mut leidos: BTreeMap<u8, String> = BTreeMap::new();
        for (i, indice) in f.interfaces.iter_mut().zip(nombres) {
            if !leidos.contains_key(&indice) {
                // Uno que dejó de contestar no se sigue preguntando.
                let Some(texto) = self.leer_cadena(ranura, indice) else { break };
                leidos.insert(indice, texto);
            }
            i.nombre = leidos.get(&indice).cloned().unwrap_or_default();
        }
        let bytes = f.a_bytes();
        let memoria = biblioteca::Memoria::crear(bytes.len() as u64).con("MemoriaCrear para la ficha USB")?;
        memoria.escribir(0, &bytes).con("MemoriaEscribir de la ficha USB")?;
        Ok(((bytes.len() as u32).to_le_bytes().to_vec(), Vec::from([memoria.duplicar_igual().con("ManijaDuplicar de la ficha USB")?])))
    }
}

impl ClienteRemoto {
    /// Deja en la zona lo que llegó por copia y cómo fue cada paquete.
    fn dejar(&self, e: &Entrada, t: &Terminada) -> Result<(), Fallo> {
        if e.zona == SIN_ZONA {
            return Ok(());
        }
        let z = self.zona(e)?;
        let desde = e.desplazamiento as usize;
        let largo = t.datos.len().min(e.largo as usize);
        z.mapa.copiar_a(desde, &t.datos[..largo])?;
        let base = desde + paquetes_en(e.largo as usize);
        for (k, p) in t.paquetes.iter().take(e.paquetes as usize).enumerate() {
            z.mapa.copiar_a(base + k * BYTES_PAQUETE, &paquete_a_bytes(p))?;
        }
        Ok(())
    }
}
