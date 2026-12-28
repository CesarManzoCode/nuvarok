//! Lo común a cualquier maestro: enumeración, periféricos, alertas, flujos y
//! reloj detenido.
//!
//! Cada flujo ocupa sus propias columnas de la trama, así que abrir o cerrar uno
//! no mueve a los que ya suenan (no hay que reprogramar sus periféricos).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use controlador::fallo::Causa;
use controlador::familias::sonido::{AparatoSoundWire, PuertoSoundWire};
use controlador::{Avisos, Con, Fallo, espera};

use crate::registros::*;
use crate::{EstadoEsclavo, IdSdw, MAX_PERIFERICOS, Maestro, Transporte, forma_codificada};

/// Cuánto se espera a que aparezcan los periféricos tras arrancar el bus.
const PLAZO_ENUMERAR_US: u64 = 300_000;
/// Cuánto se espera a que un periférico se prepare para parar el reloj.
const PLAZO_PARAR_US: u64 = 200_000;
/// Renglones del diario del bus.
const MAX_NOTAS: usize = 64;

/// Un periférico enumerado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Periferico {
    pub numero: u8,
    pub id: IdSdw,
}

/// Lo que cambió en el bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suceso {
    /// Apareció uno que no estaba.
    Nuevo(Periferico),
    /// Volvió a enumerarse: perdió su configuración y hay que rehacerla.
    Reconectado(Periferico),
    Perdido(Periferico),
}

struct Nodo {
    p: Periferico,
    conectado: bool,
    oyente: Option<(Avisos, u32)>,
}

/// Un flujo que se pide al bus.
#[derive(Clone, Copy, Debug)]
pub struct PedidoSdw {
    /// El puerto de datos del maestro que llevará las muestras.
    pub puerto: u8,
    /// Hacia el anfitrión (captura).
    pub entrada: bool,
    pub frecuencia: u32,
    pub bits: u32,
    pub canales: u32,
}

#[derive(Clone, Copy)]
struct Flujo {
    pedido: PedidoSdw,
    transporte: Transporte,
    columnas: (u8, u8),
    corriendo: bool,
}

struct Interno {
    maestro: Box<dyn Maestro>,
    nodos: Vec<Nodo>,
    flujos: Vec<Option<Flujo>>,
    notas: Vec<String>,
    detenido: bool,
    /// Sucesos vistos fuera de `atender`, que los entrega en su próxima vuelta.
    pendientes: Vec<Suceso>,
}

/// Un bus SoundWire con su maestro. Las copias son el mismo bus.
#[derive(Clone)]
pub struct Bus(Arc<Mutex<Interno>>);

impl Interno {
    fn anotar(&mut self, linea: String) {
        if self.notas.len() >= MAX_NOTAS {
            self.notas.remove(MAX_NOTAS / 2);
        }
        self.notas.push(linea);
    }

    fn pagina(&mut self, dispositivo: u8, registro: u32) -> Result<u16, Fallo> {
        if registro < SIN_PAGINA {
            return Ok(registro as u16);
        }
        let paginas = [(registro >> 23) as u8, (registro >> 15) as u8];
        self.maestro.escribir(dispositivo, SCP_ADDRPAGE1 as u16, &paginas).con("SCP_AddrPage")?;
        Ok((registro as u16 & 0x7fff) | 0x8000)
    }

    fn leer(&mut self, dispositivo: u8, registro: u32, destino: &mut [u8]) -> Result<(), Fallo> {
        let corta = self.pagina(dispositivo, registro)?;
        self.maestro
            .leer(dispositivo, corta, destino)
            .con(&format!("periférico {} registro {:#010x}", dispositivo, registro))
    }

    fn escribir(&mut self, dispositivo: u8, registro: u32, datos: &[u8]) -> Result<(), Fallo> {
        let corta = self.pagina(dispositivo, registro)?;
        self.maestro
            .escribir(dispositivo, corta, datos)
            .con(&format!("periférico {} registro {:#010x}", dispositivo, registro))
    }

    fn nodo(&self, numero: u8) -> Option<&Nodo> {
        self.nodos.iter().find(|n| n.p.numero == numero)
    }

    /// Da número a todo el que espera como número 0.
    fn enumerar(&mut self, sucesos: &mut Vec<Suceso>) {
        for _ in 0..MAX_PERIFERICOS {
            if self.maestro.pings()[0] != EstadoEsclavo::Conectado {
                return;
            }
            let mut b = [0u8; 6];
            if let Err(f) = self.maestro.leer(0, SCP_DEVID_0 as u16, &mut b) {
                self.anotar(format!("no se pudo leer el DevId del número 0: {}", f));
                return;
            }
            let id = IdSdw::de_bytes(b);
            if id.fabricante == 0 && id.pieza == 0 {
                self.anotar(format!("DevId vacío en el número 0: {:02x?}", b));
                return;
            }
            let previo = self.nodos.iter().position(|n| n.p.id == id && !n.conectado);
            let numero = match previo {
                Some(i) => self.nodos[i].p.numero,
                None => match (1..=MAX_PERIFERICOS as u8).find(|&n| self.nodo(n).is_none()) {
                    Some(n) => n,
                    None => {
                        self.anotar(String::from("no quedan números de periférico"));
                        return;
                    }
                },
            };
            if let Err(f) = self.maestro.escribir(0, SCP_DEVNUMBER as u16, &[numero]) {
                self.anotar(format!("no se pudo dar el número {} a {}: {}", numero, id.texto(), f));
                return;
            }
            let p = Periferico { numero, id };
            match previo {
                Some(i) => {
                    self.nodos[i].conectado = true;
                    sucesos.push(Suceso::Reconectado(p));
                }
                None => {
                    self.nodos.push(Nodo { p, conectado: true, oyente: None });
                    sucesos.push(Suceso::Nuevo(p));
                }
            }
            self.anotar(format!("periférico {}: {} (clase {:#04x}, único {}, versión {})", numero, id.texto(), id.clase, id.unico, id.version));
            espera::pausa_ms(1);
        }
    }

    /// Activa el banco inactivo (la trama no cambia).
    fn cambiar_banco(&mut self) -> Result<(), Fallo> {
        let (filas, columnas) = self.maestro.forma();
        let Some(forma) = forma_codificada(filas, columnas) else {
            return Err(Fallo::protocolo(format!("forma de trama imposible: {}x{}", filas, columnas)));
        };
        let destino = SCP_FRAMECTRL + u32::from(self.maestro.banco_activo() ^ 1) * BANCO;
        self.escribir(DIFUSION, destino, &[forma])
    }

    /// Las columnas libres para `ancho`, de derecha a izquierda.
    fn columnas_libres(&self, ancho: u32, columnas: u32) -> Option<(u8, u8)> {
        let ocupada = |c: u32| {
            self.flujos.iter().flatten().any(|f| (u32::from(f.columnas.0)..=u32::from(f.columnas.1)).contains(&c))
        };
        // La columna 0 es la de control.
        let mut fin = columnas.checked_sub(1)?;
        while fin >= ancho {
            let inicio = fin + 1 - ancho;
            match (inicio..=fin).rev().find(|&c| ocupada(c)) {
                None => return Some((inicio as u8, fin as u8)),
                Some(c) => fin = c.checked_sub(1)?,
            }
        }
        None
    }
}

impl Bus {
    pub fn nuevo(maestro: Box<dyn Maestro>) -> Bus {
        Bus(Arc::new(Mutex::new(Interno { maestro, nodos: Vec::new(), flujos: Vec::new(), notas: Vec::new(), detenido: false, pendientes: Vec::new() })))
    }

    /// Arranca el maestro y enumera. Sin periféricos no es un error.
    pub fn iniciar(&self) -> Result<Vec<Periferico>, Fallo> {
        let mut b = self.0.tomar();
        b.maestro.iniciar().con("maestro SoundWire")?;
        let mut sucesos = Vec::new();
        espera::hasta(PLAZO_ENUMERAR_US, || b.maestro.pings()[0] == EstadoEsclavo::Conectado);
        b.enumerar(&mut sucesos);
        b.maestro.habilitar_interrupciones(true);
        Ok(b.nodos.iter().filter(|n| n.conectado).map(|n| n.p).collect())
    }

    pub fn perifericos(&self) -> Vec<Periferico> {
        self.0.tomar().nodos.iter().filter(|n| n.conectado).map(|n| n.p).collect()
    }

    /// El aparato que se entrega al módulo del códec.
    pub fn aparato(&self, p: Periferico) -> Box<dyn AparatoSoundWire> {
        Box::new(Aparato { bus: self.0.clone(), p })
    }

    /// Lo pendiente del maestro: alertas (que se avisan a quien las pidió),
    /// altas y bajas.
    pub fn atender(&self) -> (Vec<Suceso>, Vec<String>) {
        let mut b = self.0.tomar();
        if b.detenido {
            return (Vec::new(), Vec::new());
        }
        let mut sucesos = core::mem::take(&mut b.pendientes);
        let s = b.maestro.atender();
        if !s.estados {
            return (sucesos, s.errores);
        }
        let pings = b.maestro.pings();
        for i in 0..b.nodos.len() {
            let p = b.nodos[i].p;
            let estado = pings.get(usize::from(p.numero)).copied().unwrap_or_default();
            match estado {
                EstadoEsclavo::Ausente if b.nodos[i].conectado => {
                    b.nodos[i].conectado = false;
                    sucesos.push(Suceso::Perdido(p));
                }
                EstadoEsclavo::Alerta => {
                    let mut int1 = [0u8; 1];
                    if b.leer(p.numero, SCP_INT1, &mut int1).is_ok() {
                        let bus = int1[0] & (SCP_INT1_PARIDAD | SCP_INT1_CHOQUE);
                        if bus != 0 && b.escribir(p.numero, SCP_INT1, &[bus]).is_err() {
                            b.anotar(format!("periférico {}: no se pudo borrar SCP_IntStat1", p.numero));
                        }
                    }
                    let entregado = match &b.nodos[i].oyente {
                        Some((avisos, numero)) => avisos.avisar(*numero, [u64::from(int1[0]), 0, 0, 0]).is_ok(),
                        None => false,
                    };
                    if !entregado && int1[0] & SCP_INT1_IMPL_DEF != 0 {
                        // Sin quien lo atienda, se enmascara para no repetir.
                        let _ = b.escribir(p.numero, SCP_INTMASK1, &[0]);
                    }
                }
                _ => {}
            }
        }
        if pings[0] == EstadoEsclavo::Conectado {
            b.enumerar(&mut sucesos);
        }
        (sucesos, s.errores)
    }

    /// Reserva columnas, prepara el puerto del maestro y devuelve el flujo y lo
    /// que cada periférico de él programa en el suyo.
    pub fn abrir_flujo(&self, pedido: PedidoSdw) -> Result<(usize, PuertoSoundWire), Fallo> {
        let mut b = self.0.tomar();
        let dr = b.maestro.frecuencia_dr();
        let (_, columnas) = b.maestro.forma();
        if pedido.frecuencia == 0 || dr % pedido.frecuencia != 0 || pedido.bits == 0 || pedido.bits > 32 || pedido.canales == 0 || pedido.canales > 8 {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("SoundWire a {} bit/s no lleva {} Hz, {} bits, {} canales", dr, pedido.frecuencia, pedido.bits, pedido.canales),
            ));
        }
        let intervalo = dr / pedido.frecuencia;
        let por_columna = intervalo / columnas;
        let carga = pedido.bits * pedido.canales + 1;
        if por_columna == 0 {
            return Err(Fallo::nuevo(Causa::NoSoportado, format!("SoundWire: {} Hz no cabe en la trama de {} columnas", pedido.frecuencia, columnas)));
        }
        let ancho = carga.div_ceil(por_columna);
        let libres = b.columnas_libres(ancho, columnas).ok_or_else(|| {
            Fallo::nuevo(Causa::Lleno, format!("SoundWire sin ancho de banda: el flujo pide {} columnas", ancho))
        })?;
        let canales_mascara = (1u32 << pedido.canales) - 1;
        b.maestro.preparar_puerto(pedido.puerto, pedido.entrada, canales_mascara).con("puerto del maestro")?;
        let transporte = Transporte {
            intervalo,
            desplazamiento1: 1,
            desplazamiento2: 0,
            hinicio: libres.0,
            hfin: libres.1,
            modo_bloque: 0,
            grupo_bloque: 0,
        };
        let flujo = Flujo { pedido, transporte, columnas: libres, corriendo: false };
        let id = match b.flujos.iter().position(Option::is_none) {
            Some(i) => {
                b.flujos[i] = Some(flujo);
                i
            }
            None => {
                b.flujos.push(Some(flujo));
                b.flujos.len() - 1
            }
        };
        let esclavo = PuertoSoundWire {
            puerto: 0,
            canales: canales_mascara as u8,
            bits: pedido.bits as u8,
            intervalo_muestra: intervalo.min(u32::from(u16::MAX)) as u16,
            desplazamiento1: transporte.desplazamiento1,
            desplazamiento2: transporte.desplazamiento2,
            hinicio: transporte.hinicio,
            hfin: transporte.hfin,
            modo_bloque: transporte.modo_bloque,
            grupo_bloque: transporte.grupo_bloque,
        };
        Ok((id, esclavo))
    }

    /// Enciende el puerto del maestro y activa el banco donde los periféricos
    /// ya tienen los suyos.
    pub fn iniciar_flujo(&self, id: usize) -> Result<(), Fallo> {
        let mut b = self.0.tomar();
        let Some(Some(f)) = b.flujos.get(id).copied() else {
            return Err(Fallo::protocolo("flujo SoundWire que no existe"));
        };
        if f.corriendo {
            return Ok(());
        }
        let mascara = ((1u32 << f.pedido.canales) - 1) as u8;
        for banco in 0..2 {
            b.maestro.programar_puerto(f.pedido.puerto, f.pedido.bits as u8, &f.transporte, banco)?;
            b.maestro.habilitar_puerto(f.pedido.puerto, mascara, banco);
        }
        b.cambiar_banco().con("cambio de banco al arrancar")?;
        if let Some(x) = b.flujos[id].as_mut() {
            x.corriendo = true;
        }
        Ok(())
    }

    pub fn detener_flujo(&self, id: usize) {
        let mut b = self.0.tomar();
        let Some(Some(f)) = b.flujos.get(id).copied() else { return };
        if !f.corriendo {
            return;
        }
        for banco in 0..2 {
            b.maestro.habilitar_puerto(f.pedido.puerto, 0, banco);
        }
        if let Err(e) = b.cambiar_banco() {
            b.anotar(format!("al detener el flujo del puerto {}: {}", f.pedido.puerto, e));
        }
        if let Some(x) = b.flujos[id].as_mut() {
            x.corriendo = false;
        }
    }

    pub fn cerrar_flujo(&self, id: usize) {
        self.detener_flujo(id);
        if let Some(f) = self.0.tomar().flujos.get_mut(id) {
            *f = None;
        }
    }

    /// Para el reloj del bus (los periféricos guardan su estado, modo 0).
    pub fn suspender(&self) -> Result<(), Fallo> {
        let mut b = self.0.tomar();
        if b.detenido {
            return Ok(());
        }
        b.maestro.habilitar_interrupciones(false);
        let numeros: Vec<u8> = b.nodos.iter().filter(|n| n.conectado).map(|n| n.p.numero).collect();
        for &n in &numeros {
            if let Err(f) = b.escribir(n, SCP_SYSTEMCTRL, &[SCP_SYSTEMCTRL_PREPARAR | SCP_SYSTEMCTRL_DESPERTAR]) {
                b.anotar(format!("periférico {}: no se pudo preparar la parada de reloj: {}", n, f));
                continue;
            }
            let listo = espera::hasta(PLAZO_PARAR_US, || {
                let mut s = [0u8; 1];
                b.leer(n, SCP_STAT, &mut s).is_ok() && s[0] & SCP_STAT_NO_PARADO == 0
            });
            if !listo {
                b.anotar(format!("periférico {}: no terminó de prepararse para parar el reloj", n));
            }
        }
        if !numeros.is_empty()
            && let Err(f) = b.escribir(DIFUSION, SCP_CTRL, &[SCP_CTRL_PARAR_YA])
        {
            b.anotar(format!("difusión de parada de reloj: {}", f));
        }
        b.maestro.parar_reloj().con("parar el reloj SoundWire")?;
        b.detenido = true;
        Ok(())
    }

    /// Vuelve a dar reloj; devuelve lo que cambió (los periféricos que hay que
    /// reconfigurar vienen como `Reconectado`).
    pub fn reanudar(&self) -> Result<Vec<Suceso>, Fallo> {
        let mut b = self.0.tomar();
        if !b.detenido {
            return Ok(Vec::new());
        }
        let perdido = b.maestro.reanudar_reloj().con("reanudar el reloj SoundWire")?;
        b.detenido = false;
        let mut sucesos = Vec::new();
        if perdido {
            for n in &mut b.nodos {
                n.conectado = false;
            }
            for f in b.flujos.iter_mut().flatten() {
                f.corriendo = false;
            }
            espera::hasta(PLAZO_ENUMERAR_US, || b.maestro.pings()[0] == EstadoEsclavo::Conectado);
        } else {
            let numeros: Vec<u8> = b.nodos.iter().filter(|n| n.conectado).map(|n| n.p.numero).collect();
            for n in numeros {
                if let Err(f) = b.escribir(n, SCP_SYSTEMCTRL, &[0]) {
                    b.anotar(format!("periférico {}: {}", n, f));
                }
            }
        }
        b.enumerar(&mut sucesos);
        // Los puertos del maestro se vuelven a preparar antes de arrancarlos.
        let abiertos: Vec<PedidoSdw> = b.flujos.iter().flatten().map(|f| f.pedido).collect();
        for p in abiertos {
            b.maestro.preparar_puerto(p.puerto, p.entrada, (1u32 << p.canales) - 1)?;
        }
        b.maestro.habilitar_interrupciones(true);
        Ok(sucesos)
    }

    /// El informe del bus y sus periféricos.
    pub fn describir(&self) -> String {
        let b = self.0.tomar();
        let mut t = b.maestro.describir();
        t.push('\n');
        for n in &b.nodos {
            t.push_str(&format!(
                "  periférico {}: {}{}\n",
                n.p.numero,
                n.p.id.texto(),
                if n.conectado { "" } else { " (perdido)" }
            ));
        }
        for n in &b.notas {
            t.push_str(&format!("  {}\n", n));
        }
        t
    }
}

/// Un periférico visto por el módulo de su códec.
struct Aparato {
    bus: Arc<Mutex<Interno>>,
    p: Periferico,
}

impl Aparato {
    /// Un periférico que se reinicia (lo pide su códec al cambiarle el
    /// firmware) se suelta del bus y vuelve como número 0: se le devuelve el
    /// suyo sin esperar a `atender`. Dice si volvió.
    fn recuperar(&self, b: &mut Interno) -> bool {
        let pings = b.maestro.pings();
        let ausente = pings.get(usize::from(self.p.numero)).copied().unwrap_or_default() == EstadoEsclavo::Ausente;
        if pings[0] != EstadoEsclavo::Conectado || !ausente {
            return false;
        }
        if let Some(n) = b.nodos.iter_mut().find(|n| n.p.numero == self.p.numero) {
            n.conectado = false;
        }
        let mut sucesos = Vec::new();
        b.enumerar(&mut sucesos);
        // Quien lo reinició ya sabe que perdió su configuración.
        let propio = Suceso::Reconectado(self.p);
        b.pendientes.extend(sucesos.into_iter().filter(|s| *s != propio));
        b.nodo(self.p.numero).is_some_and(|n| n.conectado)
    }

    fn con_nodo<T>(&self, mut f: impl FnMut(&mut Interno) -> Result<T, Fallo>) -> Result<T, Fallo> {
        let mut b = self.bus.tomar();
        if b.detenido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el bus SoundWire tiene el reloj detenido"));
        }
        if !b.nodo(self.p.numero).is_some_and(|n| n.conectado) && !self.recuperar(&mut b) {
            return Err(Fallo::ausente(&format!("periférico SoundWire {}", self.p.id.texto())));
        }
        let r = f(&mut b);
        if r.is_err() && self.recuperar(&mut b) {
            return f(&mut b);
        }
        r
    }
}

impl AparatoSoundWire for Aparato {
    fn fabricante(&self) -> u16 {
        self.p.id.fabricante
    }

    fn pieza(&self) -> u16 {
        self.p.id.pieza
    }

    fn clase(&self) -> u8 {
        self.p.id.clase
    }

    fn unico(&self) -> u8 {
        self.p.id.unico
    }

    fn leer(&self, registro: u32) -> Result<u8, Fallo> {
        self.con_nodo(|b| {
            let mut v = [0u8; 1];
            b.leer(self.p.numero, registro, &mut v)?;
            Ok(v[0])
        })
    }

    fn escribir(&self, registro: u32, valor: u8) -> Result<(), Fallo> {
        self.con_nodo(|b| b.escribir(self.p.numero, registro, &[valor]))
    }

    fn avisar_alertas(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let copia = avisos.duplicar()?;
        let mut b = self.bus.tomar();
        match b.nodos.iter_mut().find(|n| n.p.numero == self.p.numero) {
            Some(n) => {
                n.oyente = Some((copia, aviso));
                Ok(())
            }
            None => Err(Fallo::ausente("el periférico SoundWire")),
        }
    }
}
