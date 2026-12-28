//! `Adaptador<C>`: el `ControladorRed` de cualquier chip de Ethernet por USB.
//!
//! - Recepción: varias lecturas bulk siempre en vuelo; `Chip::desarmar` parte
//!   cada una en tramas.
//! - Envío: con menos de dos transferencias en vuelo la trama sale enseguida;
//!   si no, se junta con las que siguen (`Chip::armar`) y sale al terminar una.
//! - Un punto que rechaza se despeja; muchos errores seguidos reinician las
//!   colas, y si tampoco sirve el aparato se da por ausente.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::usb::Transferencia;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades, Reanudacion, Suma,
    Trama,
};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};

use crate::Usb;

const AVISO_RX: u32 = 1;
const AVISO_TX: u32 = 2;
const AVISO_INT: u32 = 3;
const AVISO_RETIRO: u32 = 4;
/// Errores seguidos antes de reiniciar las colas.
const ERRORES_PARA_REINICIAR: u32 = 8;
/// Reinicios de colas sin una transferencia buena antes de rendirse.
const MAX_REINICIOS: u32 = 4;

#[derive(Clone, Copy, Debug)]
pub struct Puntos {
    pub entrada: u8,
    pub salida: u8,
    /// Paquete máximo del de salida.
    pub paquete: usize,
    /// El de interrupción y su paquete máximo.
    pub interrupcion: Option<(u8, usize)>,
}

#[derive(Clone, Copy, Debug)]
pub struct Medidas {
    /// Bytes de cada lectura y cuántas en vuelo.
    pub rx: usize,
    pub rx_en_vuelo: u32,
    /// Lo más que junta una transferencia de envío.
    pub tx: usize,
}

impl Default for Medidas {
    fn default() -> Medidas {
        Medidas { rx: 2048, rx_en_vuelo: 8, tx: 16 * 1024 }
    }
}

/// Lo que sale de partir una transferencia recibida.
#[derive(Default)]
pub struct Recibo {
    pub tramas: Vec<Trama>,
    pub errores: u64,
    pub perdidas: u64,
}

impl Recibo {
    /// Una trama sin CRC. Las más cortas que una cabecera cuentan como error.
    pub fn entregar(&mut self, datos: &[u8], suma: Suma, vlan: Option<u16>) {
        if datos.len() < 14 {
            self.errores += 1;
            return;
        }
        self.tramas.push(Trama { datos: datos.to_vec(), suma, vlan, cola: 0 });
    }

    pub fn simple(&mut self, datos: &[u8]) {
        self.entregar(datos, Suma::SinComprobar, None);
    }
}

/// Lo propio de un chip. Todo lo que no sobrescriba responde que no lo sabe
/// hacer.
pub trait Chip: Send + 'static {
    fn nombre(&self) -> String;
    fn mac(&self) -> [u8; 6];
    fn puntos(&self) -> Puntos;

    fn capacidades(&self) -> Capacidades {
        Capacidades::default()
    }

    fn medidas(&self) -> Medidas {
        Medidas::default()
    }

    /// Agrega la trama a `bufer` con su cabecera. `false`, sin tocarlo, si no
    /// cabe junto a lo que ya hay (vacío siempre cabe).
    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx>;

    /// Antes de mandar `bufer`; `true` si hay que terminar con un paquete vacío
    /// cuando el largo es múltiplo del paquete.
    fn cerrar(&mut self, _bufer: &mut Vec<u8>) -> bool {
        true
    }

    fn desarmar(&mut self, datos: &[u8], recibo: &mut Recibo);

    /// Lo que llegó por el punto de interrupción; `true` si hay que releer el
    /// enlace.
    fn interrupcion(&mut self, _usb: &Usb, _datos: &[u8]) -> bool {
        true
    }

    /// Lee el enlace y ajusta el MAC a él.
    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo>;

    fn contadores(&self, _usb: &Usb, _c: &mut Contadores) {}

    fn describir(&self, _usb: &Usb) -> String {
        String::new()
    }

    fn fijar_mac(&mut self, _usb: &Usb, _mac: [u8; 6]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cambiar la dirección MAC"))
    }

    fn fijar_mtu(&mut self, _usb: &Usb, _mtu: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cambiar el MTU"))
    }

    fn filtrar(&mut self, _usb: &Usb, _filtro: &Filtro) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("filtrar por dirección"))
    }

    fn filtrar_vlan(&mut self, _usb: &Usb, _vlan: Option<&[u16]>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("las VLAN en el chip"))
    }

    fn negociar(&mut self, _usb: &Usb, _como: Negociar) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("elegir la velocidad del enlace"))
    }

    fn despertar_con(&mut self, _usb: &Usb, _que: Despertar) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("despertar al equipo"))
    }

    /// Arma el despertar pedido antes de dormir; `true` si el puerto debe
    /// quedar escuchando al aparato.
    fn dormir(&mut self, _usb: &Usb) -> Result<bool, Fallo> {
        Ok(false)
    }

    /// Vuelve a dejar el chip como estaba tras dormir.
    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo>;

    /// Deja el chip sin recibir ni enviar.
    fn detener(&mut self, _usb: &Usb) {}

    /// Lo de `ControladorRed` del mismo nombre.
    fn recuerdo(&self) -> Option<String> {
        None
    }

    fn recordar(&mut self, _guardado: Option<&[u8]>) {}

    fn por_recordar(&mut self) -> Option<Option<Vec<u8>>> {
        None
    }

    fn olvidar(&mut self) {}
}

pub struct Adaptador<C: Chip> {
    usb: Usb,
    chip: C,
    diario: Diario,
    enlace: EstadoEnlace,
    cont: Contadores,
    rx: BTreeSet<u64>,
    tx: BTreeSet<u64>,
    int: Option<u64>,
    pendiente: Vec<u8>,
    pendientes: u64,
    errores_seguidos: u32,
    reinicios: u32,
    suspendido: bool,
    ausente: bool,
}

impl<C: Chip> Adaptador<C> {
    /// El chip ya iniciado: arranca las colas.
    pub fn nuevo(usb: Usb, chip: C, diario: Diario) -> Result<Box<dyn ControladorRed>, Fallo> {
        let mut a = Adaptador {
            usb,
            chip,
            diario,
            enlace: EstadoEnlace::default(),
            cont: Contadores::default(),
            rx: BTreeSet::new(),
            tx: BTreeSet::new(),
            int: None,
            pendiente: Vec::new(),
            pendientes: 0,
            errores_seguidos: 0,
            reinicios: 0,
            suspendido: false,
            ausente: false,
        };
        if let Err(f) = a.usb.aparato.avisar_retiro(&a.usb.avisos, AVISO_RETIRO) {
            a.diario.avisar(format!("no se sabrá enseguida si se desenchufa: {}", f));
        }
        a.llenar()?;
        match a.chip.leer_enlace(&a.usb) {
            Ok(e) => a.enlace = e,
            Err(f) => a.diario.avisar(format!("leer el enlace al arrancar: {}", f)),
        }
        a.diario.anotar(format!("colas en marcha; {}", a.enlace.texto()));
        Ok(Box::new(a))
    }

    /// Deja en vuelo las lecturas que falten.
    fn llenar(&mut self) -> Result<(), Fallo> {
        if self.suspendido || self.ausente {
            return Ok(());
        }
        let (p, m) = (self.chip.puntos(), self.chip.medidas());
        while (self.rx.len() as u32) < m.rx_en_vuelo {
            let id = self.usb.aparato.encolar(p.entrada, Transferencia::Leer(m.rx), &self.usb.avisos, AVISO_RX)?;
            self.rx.insert(id);
        }
        if self.int.is_none()
            && let Some((punto, largo)) = p.interrupcion
        {
            self.int = Some(self.usb.aparato.encolar(punto, Transferencia::Leer(largo), &self.usb.avisos, AVISO_INT)?);
        }
        Ok(())
    }

    fn rellenar(&mut self) {
        if let Err(f) = self.llenar() {
            if f.causa == Causa::Ausente {
                self.ausente = true;
            } else if f.causa != Causa::Lleno {
                self.diario.avisar(format!("encolar lecturas: {}", f));
            }
        }
    }

    fn fallo_de(&mut self, punto: u8, f: Fallo) {
        match f.causa {
            Causa::Ausente => self.ausente = true,
            // Cancelada a propósito.
            Causa::Suspendido => {}
            _ => {
                self.errores_seguidos = self.errores_seguidos.saturating_add(1);
                if self.errores_seguidos <= 2 {
                    self.diario.avisar(format!("transferencia en el punto {:#04x}: {}", punto, f));
                }
                if f.causa == Causa::Rechazado
                    && let Err(e) = self.usb.aparato.despejar(punto)
                {
                    self.diario.avisar(format!("despejar el punto {:#04x}: {}", punto, e));
                }
                if self.errores_seguidos >= ERRORES_PARA_REINICIAR {
                    self.reiniciar_colas();
                }
            }
        }
    }

    fn reiniciar_colas(&mut self) {
        self.reinicios = self.reinicios.saturating_add(1);
        if self.reinicios > MAX_REINICIOS {
            self.diario.avisar("las transferencias siguen fallando tras reiniciar las colas: se suelta el aparato");
            self.ausente = true;
            return;
        }
        self.diario.avisar(format!("{} errores seguidos: se reinician las colas (vez {})", self.errores_seguidos, self.reinicios));
        self.errores_seguidos = 0;
        let p = self.chip.puntos();
        for punto in [p.entrada, p.salida] {
            if let Err(f) = self.usb.aparato.cancelar(punto).and_then(|()| self.usb.aparato.despejar(punto)) {
                self.diario.avisar(format!("reiniciar el punto {:#04x}: {}", punto, f));
            }
        }
    }

    /// Cancela lo que está en vuelo y recoge lo que ya terminó; lo demás se
    /// recoge cuando llegue su aviso.
    fn parar(&mut self) -> usize {
        let p = self.chip.puntos();
        let mut puntos = alloc::vec![p.entrada, p.salida];
        puntos.extend(p.interrupcion.map(|i| i.0));
        for punto in puntos {
            if let Err(f) = self.usb.aparato.cancelar(punto)
                && f.causa != Causa::Ausente
            {
                self.diario.avisar(format!("cancelar el punto {:#04x}: {}", punto, f));
            }
        }
        let perdidas = self.tx.len() + self.pendientes as usize;
        for id in self.rx.iter().chain(self.tx.iter()).chain(self.int.iter()) {
            let _ = self.usb.aparato.recoger(*id);
        }
        self.rx.clear();
        self.tx.clear();
        self.int = None;
        self.pendiente.clear();
        self.pendientes = 0;
        perdidas
    }

    fn mandar(&mut self) -> Result<(), ErrorTx> {
        if self.pendiente.is_empty() {
            return Ok(());
        }
        let mut b = core::mem::take(&mut self.pendiente);
        let n = core::mem::take(&mut self.pendientes);
        let vacio = self.chip.cerrar(&mut b);
        let p = self.chip.puntos();
        match self.usb.aparato.encolar(p.salida, Transferencia::Escribir(b, vacio), &self.usb.avisos, AVISO_TX) {
            Ok(id) => {
                self.tx.insert(id);
                Ok(())
            }
            Err(f) => {
                self.cont.tx_errores = self.cont.tx_errores.saturating_add(n);
                match f.causa {
                    Causa::Ausente => {
                        self.ausente = true;
                        Err(ErrorTx::Ausente)
                    }
                    Causa::Lleno => Err(ErrorTx::ColaLlena),
                    _ => {
                        self.diario.avisar(format!("encolar un envío: {}", f));
                        Err(ErrorTx::ColaLlena)
                    }
                }
            }
        }
    }

    fn enlace_nuevo(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        match self.chip.leer_enlace(&self.usb) {
            Ok(e) if e != self.enlace => {
                self.enlace = e;
                self.diario.anotar(e.texto());
                Some(e)
            }
            Ok(_) => None,
            Err(f) => {
                if f.causa == Causa::Ausente || self.usb.aparato.ausente() {
                    self.ausente = true;
                } else {
                    self.errores_seguidos = self.errores_seguidos.saturating_add(1);
                    self.diario.anotar(format!("leer el enlace: {}", f));
                }
                None
            }
        }
    }
}

impl<C: Chip> Drop for Adaptador<C> {
    fn drop(&mut self) {
        if !self.ausente && !self.usb.aparato.ausente() {
            self.parar();
            self.chip.detener(&self.usb);
        }
    }
}

impl<C: Chip> Comun for Adaptador<C> {
    fn describir(&self) -> String {
        let p = self.chip.puntos();
        let mut t = format!(
            "{} por USB {:04x}:{:04x} en {}, puntos {:#04x}/{:#04x}, {}\n",
            self.chip.nombre(),
            self.usb.aparato.fabricante(),
            self.usb.aparato.producto(),
            self.usb.aparato.ruta(),
            p.entrada,
            p.salida,
            self.enlace.texto()
        );
        t.push_str(&self.chip.describir(&self.usb));
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.suspendido = true;
        let perdidas = self.parar();
        notas.push(format!("transferencias canceladas; {} envíos perdidos", perdidas));
        let despertar = match self.chip.dormir(&self.usb) {
            Ok(d) => d,
            Err(f) => {
                notas.push(format!("preparar el chip para dormir: {}", f));
                false
            }
        };
        match self.usb.aparato.suspender(despertar) {
            Ok(()) => notas.push(format!("puerto suspendido{}", if despertar { ", el aparato puede despertar al equipo" } else { "" })),
            Err(f) => notas.push(format!("suspender el puerto: {}", f)),
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        if let Err(f) = self.usb.aparato.reanudar() {
            if f.causa == Causa::Ausente {
                self.ausente = true;
                return Err(f);
            }
            notas.push(format!("reanudar el puerto: {}", f));
        }
        self.chip.despertar(&mut self.usb)?;
        self.suspendido = false;
        self.errores_seguidos = 0;
        self.enlace = EstadoEnlace::default();
        self.llenar()?;
        notas.push(String::from("chip programado de nuevo y colas en marcha"));
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl<C: Chip> ControladorRed for Adaptador<C> {
    fn recuerdo(&self) -> Option<String> {
        self.chip.recuerdo()
    }

    fn recordar(&mut self, guardado: Option<&[u8]>) {
        self.chip.recordar(guardado);
    }

    fn por_recordar(&mut self) -> Option<Option<Vec<u8>>> {
        self.chip.por_recordar()
    }

    fn olvidar(&mut self) {
        self.chip.olvidar();
    }

    fn mac(&self) -> [u8; 6] {
        self.chip.mac()
    }

    fn chip(&self) -> String {
        self.chip.nombre()
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.usb.aparato.ausente() {
            self.ausente = true;
            return None;
        }
        self.rellenar();
        self.enlace_nuevo()
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let mut novedades = Novedades::default();
        let id = paquete.datos[0];
        let puntos = self.chip.puntos();
        match numero {
            AVISO_RX => {
                let nuestra = self.rx.remove(&id);
                match self.usb.aparato.recoger(id) {
                    Ok(t) if nuestra => {
                        let mut r = Recibo::default();
                        let datos = t.datos.get(..t.largo.min(t.datos.len())).unwrap_or(&[]);
                        if !datos.is_empty() {
                            self.chip.desarmar(datos, &mut r);
                        }
                        self.errores_seguidos = 0;
                        self.reinicios = 0;
                        self.cont.rx_errores = self.cont.rx_errores.saturating_add(r.errores);
                        self.cont.rx_perdidas = self.cont.rx_perdidas.saturating_add(r.perdidas);
                        self.cont.rx_tramas = self.cont.rx_tramas.saturating_add(r.tramas.len() as u64);
                        let bytes = r.tramas.iter().map(|t| t.datos.len() as u64).sum();
                        self.cont.rx_bytes = self.cont.rx_bytes.saturating_add(bytes);
                        novedades.tramas = r.tramas;
                    }
                    Err(f) if nuestra => self.fallo_de(puntos.entrada, f),
                    _ => {}
                }
                self.rellenar();
            }
            AVISO_TX => {
                let nuestra = self.tx.remove(&id);
                match self.usb.aparato.recoger(id) {
                    Ok(_) if nuestra => self.errores_seguidos = 0,
                    Err(f) if nuestra => {
                        self.cont.tx_errores = self.cont.tx_errores.saturating_add(1);
                        self.fallo_de(puntos.salida, f);
                    }
                    _ => {}
                }
                // Lo que no se pudo mandar ya quedó contado.
                let _ = self.mandar();
            }
            AVISO_INT => {
                let nuestra = self.int == Some(id);
                if nuestra {
                    self.int = None;
                }
                match self.usb.aparato.recoger(id) {
                    Ok(t) if nuestra => {
                        self.cont.interrupciones = self.cont.interrupciones.saturating_add(1);
                        let datos = t.datos.get(..t.largo.min(t.datos.len())).unwrap_or(&[]);
                        if self.chip.interrupcion(&self.usb, datos) {
                            novedades.enlace = self.enlace_nuevo();
                        }
                    }
                    Err(f) if nuestra => {
                        if let Some((p, _)) = puntos.interrupcion {
                            self.fallo_de(p, f);
                        }
                    }
                    _ => {}
                }
                self.rellenar();
            }
            AVISO_RETIRO => self.ausente |= self.usb.aparato.ausente(),
            _ => self.rellenar(),
        }
        novedades
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        let c = self.chip.capacidades();
        if envio.cola != 0
            || (envio.suma.is_some() && !c.suma_envio)
            || (envio.vlan.is_some() && !c.vlan)
            || (envio.segmentar.is_some() && (c.segmentacion == 0 || envio.suma.is_none()))
        {
            return Err(ErrorTx::NoSoportado);
        }
        let largo = envio.datos.len();
        let tope = match envio.segmentar {
            Some(_) => c.segmentacion as usize,
            None => usize::from(c.mtu_maximo) + 18,
        };
        if largo < 14 || largo > tope {
            return Err(ErrorTx::Medida);
        }
        if !self.chip.armar(&mut self.pendiente, envio)? {
            if self.tx.len() >= 4 {
                return Err(ErrorTx::ColaLlena);
            }
            self.mandar()?;
            if !self.chip.armar(&mut self.pendiente, envio)? {
                return Err(ErrorTx::Medida);
            }
        }
        self.pendientes += 1;
        self.cont.tx_tramas = self.cont.tx_tramas.saturating_add(1);
        self.cont.tx_bytes = self.cont.tx_bytes.saturating_add(largo as u64);
        if self.tx.len() < 2 {
            self.mandar()?;
        }
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        self.chip.capacidades()
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.cont.clone();
        self.chip.contadores(&self.usb, &mut c);
        c
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        if !crate::util::mac_valida(&mac) {
            return Err(Fallo::nuevo(Causa::Argumento, "una MAC de grupo o de ceros"));
        }
        self.chip.fijar_mac(&self.usb, mac)
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if mtu < 68 || mtu > self.chip.capacidades().mtu_maximo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un MTU de {}", mtu)));
        }
        self.chip.fijar_mtu(&self.usb, mtu)
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.chip.filtrar(&self.usb, filtro)
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.chip.filtrar_vlan(&self.usb, vlan)
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        self.chip.negociar(&self.usb, como)
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        self.chip.despertar_con(&self.usb, que)
    }
}

/// Para el chip que entrega cada trama con el resultado de la suma.
pub fn suma_si(bien: bool) -> Suma {
    if bien { Suma::Bien } else { Suma::SinComprobar }
}
