//! Transferencias USB de un periférico.
//!
//! Lo que llega se pide con transferencias encoladas: su aviso llega al hilo del
//! servicio (`atender`), que las recoge y deja los paquetes en una cola; el hilo
//! del cliente los espera ahí. El aparato queda detrás de un cerrojo que solo se
//! toma lo que dura una llamada corta, así que ni el servicio ni un cliente
//! esperan al otro.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::avisos::Avisos;
use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, Punto, TipoPunto, Transferencia, tipo};
use controlador::{Causa, Fallo, Regla};
use nv::sinc::{Condvar, GuardaMutex, Mutex};
use nv::tiempo::{Duracion, plazo_en};

/// Plazo de un pedido de control.
pub const PLAZO_CONTROL_MS: u32 = 1000;
/// Bytes que se guardan sin leer antes de empezar a perder los más viejos.
const MAX_GUARDADOS: usize = 256 * 1024;
/// Terminadas de salida que nadie espera ya.
const MAX_HUERFANAS: usize = 32;

/// Una regla de módulo por cada par de fabricante y producto de la lista.
pub const fn reglas_de<const N: usize>(ids: &[(u16, u16); N]) -> [Regla; N] {
    let mut reglas = [Regla::VACIA; N];
    let mut i = 0;
    while i < N {
        reglas[i] = Regla::usb(ids[i].0, ids[i].1);
        i += 1;
    }
    reglas
}

/// Los puntos bulk de entrada y de salida de una interfaz.
pub fn bulk(i: &Interfaz) -> Result<(Punto, Punto), Fallo> {
    match (i.punto(TipoPunto::Bulk, true), i.punto(TipoPunto::Bulk, false)) {
        (Some(e), Some(s)) => Ok((*e, *s)),
        _ => Err(Fallo::protocolo(format!("la interfaz {} no tiene un punto bulk de cada sentido", i.numero))),
    }
}

/// La interfaz que eligió la regla, con su número comprobado.
pub fn primera(aparato: &dyn AparatoUsb) -> Result<Interfaz, Fallo> {
    aparato.interfaces().into_iter().next().ok_or_else(|| Fallo::protocolo("el aparato USB llegó sin interfaces"))
}

/// Cuántos bytes pedir por transferencia: el mayor múltiplo del paquete del
/// punto que no pasa de `tope`.
pub fn largo_de_lectura(p: &Punto, tope: usize) -> usize {
    let paquete = usize::from(p.paquete_maximo).max(8);
    (tope / paquete).max(1) * paquete
}

/// El aparato USB de un controlador, compartido entre sus hilos.
pub struct Usb {
    aparato: Mutex<Box<dyn AparatoUsb>>,
}

impl Usb {
    pub fn nuevo(aparato: Box<dyn AparatoUsb>) -> Usb {
        Usb { aparato: Mutex::new(aparato) }
    }

    /// El aparato, para una llamada corta.
    pub fn aparato(&self) -> GuardaMutex<'_, Box<dyn AparatoUsb>> {
        self.aparato.tomar()
    }

    /// Pedido de control de fabricante hacia el aparato, dirigido al aparato.
    pub fn fabricante_salida(&self, pedido: u8, valor: u16, indice: u16, datos: &[u8]) -> Result<(), Fallo> {
        self.control_salida(tipo::FABRICANTE | tipo::APARATO, pedido, valor, indice, datos)
    }

    /// Pedido de control de fabricante hacia el equipo; devuelve lo que contestó.
    pub fn fabricante_entrada(&self, pedido: u8, valor: u16, indice: u16, destino: &mut [u8]) -> Result<usize, Fallo> {
        self.control_entrada(tipo::FABRICANTE | tipo::APARATO, pedido, valor, indice, destino)
    }

    /// Como `fabricante_entrada`, exigiendo que conteste todo.
    pub fn fabricante_exacto(&self, pedido: u8, valor: u16, indice: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        let n = self.fabricante_entrada(pedido, valor, indice, destino)?;
        if n != destino.len() {
            return Err(Fallo::protocolo(format!("el pedido {:#04x} contestó {} bytes en vez de {}", pedido, n, destino.len())));
        }
        Ok(())
    }

    pub fn control_salida(&self, tipo: u8, pedido: u8, valor: u16, indice: u16, datos: &[u8]) -> Result<(), Fallo> {
        self.aparato()
            .control_salida(Pedido { tipo, pedido, valor, indice }, datos, PLAZO_CONTROL_MS)
            .map_err(|e| e.en(&format!("pedido {:#04x} (valor {:#06x}, índice {:#06x})", pedido, valor, indice)))
    }

    pub fn control_entrada(&self, tipo: u8, pedido: u8, valor: u16, indice: u16, destino: &mut [u8]) -> Result<usize, Fallo> {
        self.aparato()
            .control_entrada(Pedido { tipo, pedido, valor, indice }, destino, PLAZO_CONTROL_MS)
            .map_err(|e| e.en(&format!("pedido {:#04x} (valor {:#06x}, índice {:#06x})", pedido, valor, indice)))
    }
}

#[derive(Default)]
struct EstadoEntrada {
    cola: VecDeque<Vec<u8>>,
    guardados: usize,
    /// Las transferencias pedidas: `(id, punto)`.
    vuelo: Vec<(u64, u8)>,
    andando: bool,
    perdidos: u64,
    /// Lo que la detuvo.
    fallo: Option<Fallo>,
}

/// Un punto del que llega: bulk o de interrupción.
pub struct Entrada {
    pub punto: u8,
    /// El segundo punto, en los chips que se turnan entre dos.
    alterno: Option<u8>,
    /// Bytes que se piden en cada transferencia.
    pub largo: usize,
    pub aviso: u32,
    /// Transferencias a la vez.
    pub cuantas: usize,
    estado: Mutex<EstadoEntrada>,
    cambio: Condvar,
}

impl Entrada {
    pub fn nueva(punto: u8, largo: usize, aviso: u32, cuantas: usize) -> Entrada {
        Entrada { punto, alterno: None, largo, aviso, cuantas, estado: Mutex::new(EstadoEntrada::default()), cambio: Condvar::new() }
    }

    /// Con un segundo punto: queda una transferencia en cada uno, y lo que
    /// llega se guarda en el orden en que termina.
    pub fn con_alterno(mut self, alterno: Option<u8>) -> Entrada {
        self.alterno = alterno;
        self
    }

    /// Cuántas transferencias debe haber pedidas en `punto`.
    fn cupo(&self) -> usize {
        if self.alterno.is_some() { 1 } else { self.cuantas }
    }

    fn pedir(&self, usb: &Usb, avisos: &Avisos, punto: u8, e: &mut EstadoEntrada) -> Result<(), Fallo> {
        while e.vuelo.iter().filter(|(_, p)| *p == punto).count() < self.cupo() {
            let id = usb.aparato().encolar(punto, Transferencia::Leer(self.largo), avisos, self.aviso)?;
            e.vuelo.push((id, punto));
        }
        Ok(())
    }

    /// Empieza a pedir. No hace nada si ya andaba.
    pub fn arrancar(&self, usb: &Usb, avisos: &Avisos) -> Result<(), Fallo> {
        let mut e = self.estado.tomar();
        e.andando = true;
        e.fallo = None;
        self.pedir(usb, avisos, self.punto, &mut e)?;
        if let Some(otro) = self.alterno {
            self.pedir(usb, avisos, otro, &mut e)?;
        }
        Ok(())
    }

    /// Deja de pedir y cancela lo que hay en vuelo. Lo ya recibido queda.
    pub fn parar(&self, usb: &Usb) {
        let mut e = self.estado.tomar();
        if !e.andando && e.vuelo.is_empty() {
            return;
        }
        e.andando = false;
        // Un aparato que se fue ya las terminó.
        let _ = usb.aparato().cancelar(self.punto);
        if let Some(otro) = self.alterno {
            let _ = usb.aparato().cancelar(otro);
        }
        self.cambio.avisar_todos();
    }

    /// Llegó el aviso de la transferencia `id`. `filtrar` quita del paquete lo
    /// que no son datos; uno que queda vacío no se guarda.
    pub fn atender(&self, usb: &Usb, avisos: &Avisos, id: u64, filtrar: impl FnOnce(&mut Vec<u8>)) {
        let recogida = usb.aparato().recoger(id);
        let mut e = self.estado.tomar();
        match recogida {
            Err(f) if f.causa == Causa::Lleno => return,
            resultado => {
                let punto = e.vuelo.iter().position(|(v, _)| *v == id).map_or(self.punto, |i| e.vuelo.swap_remove(i).1);
                match resultado {
                    Ok(t) => {
                        let mut datos = t.datos;
                        datos.truncate(t.largo);
                        filtrar(&mut datos);
                        if !datos.is_empty() {
                            e.guardados = e.guardados.saturating_add(datos.len());
                            e.cola.push_back(datos);
                            while e.guardados > MAX_GUARDADOS {
                                let Some(viejo) = e.cola.pop_front() else { break };
                                e.guardados = e.guardados.saturating_sub(viejo.len());
                                e.perdidos = e.perdidos.saturating_add(viejo.len() as u64);
                            }
                        }
                    }
                    // La cancelación de `parar`.
                    Err(f) if f.causa == Causa::Suspendido => {}
                    Err(f) => {
                        let despejado = f.causa == Causa::Rechazado && usb.aparato().despejar(punto).is_ok();
                        if !despejado {
                            e.andando = false;
                            e.fallo = Some(f.en(&format!("el punto {:#04x}", punto)));
                        }
                    }
                }
                if e.andando && let Err(f) = self.pedir(usb, avisos, punto, &mut e) {
                    e.andando = false;
                    e.fallo = Some(f.en("volver a pedir lo que llega"));
                }
            }
        }
        self.cambio.avisar_todos();
    }

    /// Guarda datos que llegaron por la transferencia de otro puerto.
    pub fn meter(&self, datos: Vec<u8>) {
        let mut e = self.estado.tomar();
        if datos.is_empty() {
            return;
        }
        e.guardados = e.guardados.saturating_add(datos.len());
        e.cola.push_back(datos);
        while e.guardados > MAX_GUARDADOS {
            let Some(viejo) = e.cola.pop_front() else { break };
            e.guardados = e.guardados.saturating_sub(viejo.len());
            e.perdidos = e.perdidos.saturating_add(viejo.len() as u64);
        }
        self.cambio.avisar_todos();
    }

    /// El siguiente paquete; `None` si venció el plazo sin ninguno.
    pub fn paquete(&self, plazo_ms: u32) -> Result<Option<Vec<u8>>, Fallo> {
        let plazo = plazo_en(Duracion::desde_ms(u64::from(plazo_ms)));
        let mut e = self.estado.tomar();
        loop {
            if let Some(p) = e.cola.pop_front() {
                e.guardados = e.guardados.saturating_sub(p.len());
                return Ok(Some(p));
            }
            if let Some(f) = &e.fallo {
                return Err(f.clone());
            }
            if !e.andando {
                return Err(Fallo::nuevo(Causa::Suspendido, "el punto de entrada está detenido"));
            }
            let (nuevo, vencido) = self.cambio.esperar_hasta(e, plazo);
            e = nuevo;
            if vencido && e.cola.is_empty() {
                return Ok(None);
            }
        }
    }

    /// Como flujo: espera al menos un byte y copia todo lo que haya y quepa.
    pub fn leer(&self, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo> {
        if destino.is_empty() {
            return Ok(0);
        }
        let Some(primero) = self.paquete(plazo_ms)? else { return Ok(0) };
        let mut e = self.estado.tomar();
        let mut hay = 0;
        let mut trozo = primero;
        loop {
            let entra = trozo.len().min(destino.len() - hay);
            destino[hay..hay + entra].copy_from_slice(&trozo[..entra]);
            hay += entra;
            if entra < trozo.len() {
                let resto = trozo.split_off(entra);
                e.guardados = e.guardados.saturating_add(resto.len());
                e.cola.push_front(resto);
                return Ok(hay);
            }
            match e.cola.pop_front() {
                Some(t) if hay < destino.len() => {
                    e.guardados = e.guardados.saturating_sub(t.len());
                    trozo = t;
                }
                Some(t) => {
                    e.cola.push_front(t);
                    return Ok(hay);
                }
                None => return Ok(hay),
            }
        }
    }

    pub fn vaciar(&self) {
        let mut e = self.estado.tomar();
        e.cola.clear();
        e.guardados = 0;
    }

    /// Bytes que se perdieron por no leerlos.
    pub fn perdidos(&self) -> u64 {
        self.estado.tomar().perdidos
    }
}

#[derive(Default)]
struct EstadoSalida {
    terminadas: BTreeMap<u64, Result<usize, Fallo>>,
}

/// Un punto al que se manda.
pub struct Salida {
    pub punto: u8,
    /// El segundo punto, en los chips que se turnan entre dos.
    alterno: Option<u8>,
    pub aviso: u32,
    /// Bytes por transferencia como mucho.
    pub largo: usize,
    estado: Mutex<EstadoSalida>,
    cambio: Condvar,
    /// Un solo escritor a la vez: los trozos no se intercalan. Guarda si toca
    /// el segundo punto.
    turno: Mutex<bool>,
}

impl Salida {
    pub fn nueva(punto: u8, largo: usize, aviso: u32) -> Salida {
        Salida { punto, alterno: None, aviso, largo: largo.max(1), estado: Mutex::new(EstadoSalida::default()), cambio: Condvar::new(), turno: Mutex::new(false) }
    }

    pub fn con_alterno(mut self, alterno: Option<u8>) -> Salida {
        self.alterno = alterno;
        self
    }

    /// Vuelve a empezar por el primer punto.
    pub fn reiniciar_turno(&self) {
        *self.turno.tomar() = false;
    }

    pub fn atender(&self, usb: &Usb, id: u64) {
        // En su propia sentencia: el cerrojo del aparato se suelta antes de seguir.
        let recogida = usb.aparato().recoger(id);
        let resultado = match recogida {
            Err(f) if f.causa == Causa::Lleno => return,
            Err(f) => {
                if f.causa == Causa::Rechazado {
                    let _ = usb.aparato().despejar(self.punto);
                    if let Some(otro) = self.alterno {
                        let _ = usb.aparato().despejar(otro);
                    }
                }
                Err(f)
            }
            Ok(t) => Ok(t.largo),
        };
        let mut e = self.estado.tomar();
        while e.terminadas.len() >= MAX_HUERFANAS {
            e.terminadas.pop_first();
        }
        e.terminadas.insert(id, resultado);
        self.cambio.avisar_todos();
    }

    /// Manda entero, en trozos de `largo`. Con `cerrar`, termina con un paquete
    /// vacío cuando el largo es múltiplo del paquete del punto.
    pub fn escribir(&self, usb: &Usb, avisos: &Avisos, datos: &[u8], cerrar: bool, plazo_ms: u32) -> Result<(), Fallo> {
        let mut turno = self.turno.tomar();
        let plazo = plazo_en(Duracion::desde_ms(u64::from(plazo_ms)));
        let mut resto = datos;
        loop {
            let (trozo, sigue) = resto.split_at(resto.len().min(self.largo));
            resto = sigue;
            let fin = resto.is_empty();
            let punto = match self.alterno {
                Some(otro) if *turno => otro,
                _ => self.punto,
            };
            let id = usb.aparato().encolar(punto, Transferencia::Escribir(trozo.to_vec(), cerrar && fin), avisos, self.aviso)?;
            *turno = self.alterno.is_some() && !*turno;
            let mut e = self.estado.tomar();
            let hecho = loop {
                if let Some(r) = e.terminadas.remove(&id) {
                    break r;
                }
                let (nuevo, vencido) = self.cambio.esperar_hasta(e, plazo);
                e = nuevo;
                if vencido && !e.terminadas.contains_key(&id) {
                    drop(e);
                    let _ = usb.aparato().cancelar(punto);
                    return Err(Fallo::plazo(&format!("escribir en el punto {:#04x}", punto)));
                }
            };
            drop(e);
            let n = hecho.map_err(|f| f.en(&format!("escribir en el punto {:#04x}", punto)))?;
            if n != trozo.len() {
                return Err(Fallo::protocolo(format!("el punto {:#04x} aceptó {} bytes de {}", punto, n, trozo.len())));
            }
            if fin {
                return Ok(());
            }
        }
    }
}
