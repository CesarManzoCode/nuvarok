//! Un módem con control encapsulado y datos en bulk.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, TipoPunto, Transferencia, tipo};
use controlador::familias::Comun;
use controlador::familias::modem::{ControladorModem, Habla, Novedades, OfertaDatos, PuertoControl, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, espera};
use modem::{ncm, qmap};

use crate::Tubo;

const AVISO_NOTIFICA: u32 = 1;
const AVISO_DATOS: u32 = 2;
const AVISO_ENVIADO: u32 = 3;
const AVISO_RETIRO: u32 = 4;

/// Pedidos y aviso de la clase CDC (WMC 1.1 y CDC 1.2).
const ENVIAR_ENCAPSULADA: u8 = 0x00;
const PEDIR_RESPUESTA: u8 = 0x01;
const HAY_RESPUESTA: u8 = 0x01;
/// DTR, para los módems que no contestan sin ella.
const ESTADO_DE_LINEAS: u8 = 0x22;
/// NCM 1.0, 6.2.
const PARAMETROS_NTB: u8 = 0x80;
const FORMATO_NTB: u8 = 0x84;
const LARGO_NTB_ENTRADA: u8 = 0x86;

const PLAZO_MS: u32 = 2000;
/// Lo más que se pide recibir de una vez.
const MAX_DESCARGA: u32 = 16384;

/// «usb:<pci>/<puertos>:<config>.<interfaz>» sin la función.
pub fn aparato_de(ruta: &str) -> String {
    ruta.rsplit_once(':').map_or(ruta, |(a, _)| a).to_string()
}

pub struct Encapsulado {
    interfaz: u8,
    interrupcion: u8,
    paquete: usize,
    pub maximo: usize,
    lectura: Option<u64>,
    recibidos: VecDeque<Vec<u8>>,
    errores: u32,
}

impl Encapsulado {
    pub fn nuevo(i: &Interfaz, maximo: usize) -> Result<Encapsulado, Fallo> {
        let p = i
            .punto(TipoPunto::Interrupcion, true)
            .ok_or_else(|| Fallo::protocolo("la interfaz de control no tiene punto de interrupción"))?;
        Ok(Encapsulado {
            interfaz: i.numero,
            interrupcion: p.direccion,
            paquete: usize::from(p.paquete_maximo.max(8)),
            maximo: maximo.clamp(64, 0x8000),
            lectura: None,
            recibidos: VecDeque::new(),
            errores: 0,
        })
    }

    fn pedido(&self, pedido: u8, valor: u16) -> Pedido {
        Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido, valor, indice: u16::from(self.interfaz) }
    }

    pub fn escuchar(&mut self, ap: &dyn AparatoUsb, avisos: &Avisos) -> Result<(), Fallo> {
        if self.lectura.is_none() && self.errores < 8 {
            self.lectura = Some(ap.encolar(self.interrupcion, Transferencia::Leer(self.paquete), avisos, AVISO_NOTIFICA)?);
        }
        Ok(())
    }

    /// Terminó la lectura `id`: si avisa de una respuesta, la pide.
    fn avisado(&mut self, ap: &dyn AparatoUsb, avisos: &Avisos, id: u64) -> Result<bool, Fallo> {
        if self.lectura != Some(id) {
            return Ok(false);
        }
        self.lectura = None;
        let mut hay = false;
        match ap.recoger(id) {
            Ok(t) => {
                self.errores = 0;
                if t.largo >= 2 && t.datos.get(1) == Some(&HAY_RESPUESTA) {
                    let mut b = vec![0u8; self.maximo];
                    let n = ap.control_entrada(self.pedido(PEDIR_RESPUESTA, 0), &mut b, PLAZO_MS)?;
                    b.truncate(n);
                    if !b.is_empty() {
                        self.recibidos.push_back(b);
                        hay = true;
                    }
                }
            }
            Err(e) => {
                if e.causa == Causa::Rechazado {
                    let _ = ap.despejar(self.interrupcion);
                }
                self.errores = self.errores.saturating_add(1);
            }
        }
        if !ap.ausente() {
            self.escuchar(ap, avisos)?;
        }
        Ok(hay)
    }

    pub fn enviar(&self, ap: &dyn AparatoUsb, datos: &[u8]) -> Result<(), Fallo> {
        if datos.len() > self.maximo {
            return Err(Fallo::nuevo(Causa::Argumento, "orden más larga de lo que admite el módem"));
        }
        ap.control_salida(self.pedido(ENVIAR_ENCAPSULADA, 0), datos, PLAZO_MS)
    }

    pub fn dtr(&self, ap: &dyn AparatoUsb, puesta: bool) -> Result<(), Fallo> {
        ap.control_salida(self.pedido(ESTADO_DE_LINEAS, u16::from(puesta)), &[], PLAZO_MS)
    }

    fn soltar(&mut self, ap: &dyn AparatoUsb) {
        if let Some(id) = self.lectura.take() {
            let _ = ap.cancelar(self.interrupcion);
            let _ = espera::hasta(100_000, || !matches!(ap.recoger(id), Err(e) if e.causa == Causa::Lleno));
        }
        self.errores = 0;
    }
}

/// Cómo van los paquetes en el bulk.
pub enum Marco {
    /// MBIM: bloques NTB de NCM.
    Ntb { parametros: ncm::Parametros, corto: bool, secuencia: u16 },
    /// QMI: IP desnuda (versión 0) o QMAP.
    Qmi { version: u8 },
}

pub struct ModemUsb {
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    diario: Diario,
    control: Encapsulado,
    habla: Habla,
    tubo: Tubo,
    /// La interfaz de datos y la alternativa que abre sus puntos.
    datos_en: (u8, u8),
    marco: Marco,
    activos: bool,
    /// Poner DTR al arrancar y al reanudar.
    con_dtr: bool,
    llegados: VecDeque<(u8, Vec<u8>)>,
    ausente: bool,
    suspendido: bool,
    despertar: bool,
    enviados: u64,
    recibidos: u64,
}

/// Los puntos bulk de una interfaz.
pub fn bulk(i: &Interfaz) -> Option<(u8, u8)> {
    Some((i.punto(TipoPunto::Bulk, true)?.direccion, i.punto(TipoPunto::Bulk, false)?.direccion))
}

/// NCM 1.0: los parámetros del aparato, formato de 16 bits y cuánto recibir.
/// Se pide con la interfaz de datos todavía sin puntos.
pub fn preparar_ntb(ap: &dyn AparatoUsb, interfaz: u8, diario: &mut Diario) -> Result<(ncm::Parametros, bool), Fallo> {
    let pedido = |pedido, valor| Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido, valor, indice: u16::from(interfaz) };
    let mut b = [0u8; 28];
    let n = ap.control_entrada(pedido(PARAMETROS_NTB, 0), &mut b, PLAZO_MS)?;
    let mut p = b
        .get(..n)
        .and_then(ncm::Parametros::leer)
        .ok_or_else(|| Fallo::protocolo("los parámetros NTB del módem no se entienden"))?;
    let corto = p.formatos & 1 != 0;
    // Con un solo formato no se puede elegir (y algunos rechazan el pedido).
    if p.formatos & 3 == 3 && let Err(e) = ap.control_salida(pedido(FORMATO_NTB, 0), &[], PLAZO_MS) {
        diario.anotar(format!("no acepta fijar el formato NTB de 16 bits: {}", e.texto));
    }
    let entrada = p.max_entrada.clamp(2048, MAX_DESCARGA);
    if entrada != p.max_entrada {
        ap.control_salida(pedido(LARGO_NTB_ENTRADA, 0), &entrada.to_le_bytes(), PLAZO_MS)?;
        p.max_entrada = entrada;
    }
    Ok((p, corto))
}

pub struct Armado {
    pub aparato: Box<dyn AparatoUsb>,
    pub avisos: Avisos,
    pub diario: Diario,
    pub control: Encapsulado,
    pub habla: Habla,
    pub puntos: (u8, u8),
    pub datos_en: (u8, u8),
    pub marco: Marco,
    pub con_dtr: bool,
}

impl ModemUsb {
    pub fn nuevo(a: Armado) -> Result<ModemUsb, Fallo> {
        let largo = match &a.marco {
            Marco::Ntb { parametros, .. } => parametros.max_entrada as usize,
            Marco::Qmi { .. } => MAX_DESCARGA as usize,
        };
        let mut m = ModemUsb {
            aparato: a.aparato,
            avisos: a.avisos,
            diario: a.diario,
            control: a.control,
            habla: a.habla,
            tubo: Tubo::nuevo(a.puntos.0, a.puntos.1, largo),
            datos_en: a.datos_en,
            marco: a.marco,
            activos: false,
            con_dtr: a.con_dtr,
            llegados: VecDeque::new(),
            ausente: false,
            suspendido: false,
            despertar: false,
            enviados: 0,
            recibidos: 0,
        };
        m.aparato.avisar_retiro(&m.avisos, AVISO_RETIRO)?;
        m.arrancar()?;
        Ok(m)
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        if self.datos_en.1 != 0 {
            self.aparato.alternar(self.datos_en.0, self.datos_en.1)?;
        }
        if self.con_dtr {
            self.control.dtr(self.aparato.as_ref(), true)?;
        }
        self.control.escuchar(self.aparato.as_ref(), &self.avisos)?;
        if self.activos {
            self.tubo.leer(self.aparato.as_ref(), &self.avisos, AVISO_DATOS)?;
        }
        Ok(())
    }

    fn parar(&mut self) -> usize {
        self.control.soltar(self.aparato.as_ref());
        self.tubo.soltar(self.aparato.as_ref())
    }

    fn separar(&mut self, d: &[u8]) {
        match &self.marco {
            Marco::Ntb { .. } => {
                for (sesion, p) in ncm::leer(d) {
                    self.llegados.push_back((sesion, p.to_vec()));
                }
            }
            Marco::Qmi { version: 0 } => {
                if d.first().is_some_and(|b| matches!(b >> 4, 4 | 6)) {
                    self.llegados.push_back((0, d.to_vec()));
                }
            }
            Marco::Qmi { version } => {
                for (mux, p) in qmap::separar(d, *version >= 5) {
                    if let Some(sesion) = mux.checked_sub(1) {
                        self.llegados.push_back((sesion, p.to_vec()));
                    }
                }
            }
        }
    }
}

impl Comun for ModemUsb {
    fn describir(&self) -> String {
        format!(
            "control {} en la interfaz {}, datos en la {} ({}); {} paquetes enviados, {} recibidos{}",
            if self.habla == Habla::Mbim { "MBIM" } else { "QMI" },
            self.control.interfaz,
            self.datos_en.0,
            match &self.marco {
                Marco::Ntb { corto, .. } => if *corto { "NTB de 16 bits" } else { "NTB de 32 bits" },
                Marco::Qmi { version: 0 } => "IP desnuda",
                Marco::Qmi { .. } => "QMAP",
            },
            self.enviados,
            self.recibidos,
            if self.tubo.averiado() { "; el bulk de datos falla" } else { "" },
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente || self.aparato.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let perdidas = self.parar();
        let mut notas = vec![format!("transferencias paradas, {} envíos descartados", perdidas)];
        if let Err(e) = self.aparato.suspender(self.despertar) {
            notas.push(format!("no se pudo suspender el puerto: {}", e.texto));
        }
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if self.suspendido {
            self.aparato.reanudar()?;
            self.suspendido = false;
        }
        self.arrancar()?;
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: vec![String::from("módem reanudado")] })
    }
}

impl ControladorModem for ModemUsb {
    fn modelo(&self) -> String {
        let (fabricante, producto, _) = self.aparato.textos();
        format!("{} {}", fabricante, producto).trim().to_string()
    }

    fn ubicacion(&self) -> String {
        aparato_de(&self.aparato.ruta())
    }

    fn identificador(&self) -> (u16, u16) {
        (self.aparato.fabricante(), self.aparato.producto())
    }

    fn puertos(&self) -> Vec<PuertoControl> {
        let nombre = format!("usb interfaz {}", self.control.interfaz);
        vec![PuertoControl { habla: self.habla, nombre, maximo: self.control.maximo }]
    }

    fn escribir(&mut self, _puerto: usize, datos: &[u8]) -> Result<(), Fallo> {
        self.control.enviar(self.aparato.as_ref(), datos)
    }

    fn leer(&mut self, _puerto: usize) -> Result<Option<Vec<u8>>, Fallo> {
        if self.ausente() {
            return Err(Fallo::ausente("leer del módem"));
        }
        Ok(self.control.recibidos.pop_front())
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        let id = paquete.datos[0];
        match numero {
            AVISO_NOTIFICA => match self.control.avisado(self.aparato.as_ref(), &self.avisos, id) {
                Ok(hay) => n.control = hay,
                Err(e) => self.diario.avisar(format!("no se pudo leer la respuesta: {}", e)),
            },
            AVISO_DATOS => {
                if let Some(d) = self.tubo.recibido(self.aparato.as_ref(), &self.avisos, AVISO_DATOS, id) {
                    self.separar(&d);
                    n.datos = !self.llegados.is_empty();
                }
            }
            AVISO_ENVIADO => n.puede_enviar = self.tubo.enviado(self.aparato.as_ref(), id),
            AVISO_RETIRO => self.ausente = true,
            _ => {}
        }
        n
    }

    fn datos(&self) -> Option<OfertaDatos> {
        Some(OfertaDatos {
            qmap: u8::from(matches!(self.marco, Marco::Qmi { .. })),
            max_descarga: MAX_DESCARGA,
            max_datagramas: 32,
            enlace: 2,
            interfaz: u32::from(self.datos_en.0),
            sesiones: 8,
            mtu: 1500,
        })
    }

    fn activar_datos(&mut self, qmap: u8, _max_descarga: u32) -> Result<(), Fallo> {
        if let Marco::Qmi { version } = &mut self.marco {
            *version = qmap;
        }
        self.activos = true;
        self.tubo.leer(self.aparato.as_ref(), &self.avisos, AVISO_DATOS)
    }

    fn desactivar_datos(&mut self) {
        self.activos = false;
        self.tubo.soltar(self.aparato.as_ref());
        self.llegados.clear();
    }

    fn enviar_ip(&mut self, sesion: u8, paquetes: &[&[u8]]) -> Result<usize, Fallo> {
        if !self.activos || !self.tubo.hay_lugar() || paquetes.is_empty() {
            return Ok(0);
        }
        let (bloque, cuantos, corto) = match &mut self.marco {
            Marco::Ntb { parametros, corto, secuencia } => {
                let (b, n) = ncm::armar(parametros, *corto, sesion, *secuencia, paquetes);
                *secuencia = secuencia.wrapping_add(1);
                let zlp = b.len() < parametros.max_salida as usize;
                (b, n, zlp)
            }
            Marco::Qmi { version: 0 } => (paquetes[0].to_vec(), 1, true),
            Marco::Qmi { .. } => {
                let mut b = Vec::new();
                let cabe = qmap::agregar(&mut b, sesion.saturating_add(1), paquetes[0], MAX_DESCARGA as usize);
                (b, usize::from(cabe), true)
            }
        };
        if cuantos == 0 {
            // Uno que no cabe en el formato se da por enviado para que no trabe.
            self.diario.anotar(format!("paquete de {} bytes descartado: no cabe", paquetes[0].len()));
            return Ok(1);
        }
        if !self.tubo.escribir(self.aparato.as_ref(), &self.avisos, AVISO_ENVIADO, bloque, corto)? {
            return Ok(0);
        }
        self.enviados = self.enviados.saturating_add(cuantos as u64);
        Ok(cuantos)
    }

    fn recibir_ip(&mut self) -> Vec<(u8, Vec<u8>)> {
        self.recibidos = self.recibidos.saturating_add(self.llegados.len() as u64);
        self.llegados.drain(..).collect()
    }

    fn reiniciar_aparato(&mut self) -> Result<(), Fallo> {
        self.parar();
        self.aparato.reiniciar()?;
        self.arrancar()
    }

    fn despertar_remoto(&mut self, activar: bool) -> Result<(), Fallo> {
        self.despertar = activar;
        Ok(())
    }
}
