//! La clase USB de Bluetooth (Core Specification 5.4, volumen 4, parte B):
//! órdenes por control, eventos por interrupción, ACL e ISO por bulk y voz por
//! los puntos isócronos de la interfaz siguiente, cuya alternativa fija el
//! ancho reservado.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, Punto, TipoPunto, Transferencia, tipo};
use controlador::familias::bluetooth::{Capacidades, ErrorEnvio, FormatoVoz, Novedades, PaqueteHci, TipoHci, Transporte};
use controlador::{Avisos, Causa, Fallo, espera};

use crate::{Enlace, Reensamblador};

const AVISO_EVENTO: u32 = 1;
const AVISO_ACL: u32 = 2;
const AVISO_ENVIADO: u32 = 3;
const AVISO_VOZ: u32 = 4;
const AVISO_VOZ_ENVIADA: u32 = 5;
const AVISO_RETIRO: u32 = 6;

/// Transferencias de lectura en vuelo de cada clase.
const LECTURAS: usize = 4;
/// Bytes de cada lectura bulk: múltiplo del paquete en cualquier velocidad.
const LARGO_ACL: usize = 4096;
/// ACL o ISO en vuelo como mucho.
const EN_VUELO: usize = 16;
/// Voz en vuelo como mucho: más es retraso que ya no sirve.
const VOZ_EN_VUELO: usize = 8;
/// Paquetes isócronos por transferencia.
const TRAMAS: usize = 10;
/// Errores seguidos en una lectura antes de dar el chip por colgado.
const ERRORES_SEGUIDOS: u32 = 8;
const PLAZO_MS: u32 = 2000;

struct Voz {
    interfaz: u8,
    entrada: u8,
    salida: u8,
    /// Bytes por paquete isócrono de la alternativa activa.
    paquete: usize,
}

pub struct Usb {
    aparato: alloc::boxed::Box<dyn AparatoUsb>,
    avisos: Avisos,
    eventos: Punto,
    acl_entrada: u8,
    acl_salida: u8,
    /// Número de la interfaz de voz, si se pudo tomar.
    interfaz_voz: Option<u8>,
    voz: Option<Voz>,
    arrancado: bool,
    suspendido: bool,
    ausente: bool,
    lecturas_eventos: Vec<u64>,
    lecturas_acl: Vec<u64>,
    lecturas_voz: Vec<u64>,
    envios: Vec<u64>,
    envios_voz: Vec<u64>,
    de_eventos: Reensamblador,
    de_acl: Reensamblador,
    de_voz: Reensamblador,
    /// Lo llegado que todavía no se entregó.
    llegados: VecDeque<PaqueteHci>,
    errores: u32,
    averia: Option<String>,
    /// En el cargador de arranque: la orden que va por bulk.
    cargador: Option<u16>,
}

fn con_puntos(i: &Interfaz) -> Option<(Punto, u8, u8)> {
    Some((
        *i.punto(TipoPunto::Interrupcion, true)?,
        i.punto(TipoPunto::Bulk, true)?.direccion,
        i.punto(TipoPunto::Bulk, false)?.direccion,
    ))
}

impl Usb {
    /// Encuentra los puntos de la interfaz que eligió la regla y toma la de voz.
    pub fn abrir(mut aparato: alloc::boxed::Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Usb, Fallo> {
        let interfaces = aparato.interfaces();
        let primera = interfaces.first().map(|i| i.numero);
        let (eventos, acl_entrada, acl_salida) = interfaces
            .iter()
            .filter(|i| Some(i.numero) == primera)
            .find_map(con_puntos)
            .ok_or_else(|| Fallo::protocolo("la interfaz no tiene los puntos de HCI: interrupción y dos bulk"))?;
        // La voz va en la interfaz siguiente; hay aparatos sin ella.
        let interfaz_voz = primera.and_then(|n| n.checked_add(1)).filter(|&n| aparato.tomar_interfaz(n).is_ok()).filter(
            |&n| {
                aparato
                    .interfaces()
                    .iter()
                    .any(|i| i.numero == n && i.punto(TipoPunto::Isocrono, true).is_some())
            },
        );
        aparato.avisar_retiro(&avisos, AVISO_RETIRO)?;
        Ok(Usb {
            aparato,
            avisos,
            eventos,
            acl_entrada,
            acl_salida,
            interfaz_voz,
            voz: None,
            arrancado: false,
            suspendido: false,
            ausente: false,
            lecturas_eventos: Vec::new(),
            lecturas_acl: Vec::new(),
            lecturas_voz: Vec::new(),
            envios: Vec::new(),
            envios_voz: Vec::new(),
            de_eventos: Reensamblador::nuevo(TipoHci::Evento),
            de_acl: Reensamblador::nuevo(TipoHci::Acl),
            de_voz: Reensamblador::nuevo(TipoHci::Sco),
            llegados: VecDeque::new(),
            errores: 0,
            averia: None,
            cargador: None,
        })
    }

    /// Para los chips cuyo cargador de arranque recibe el firmware con una
    /// orden que va por bulk y puede contestar también por bulk (Intel). Con
    /// `Some(orden)` se entra; con `None` se vuelve a la clase estándar.
    pub fn modo_cargador(&mut self, orden: Option<u16>) {
        if !self.arrancado {
            let eventos = core::mem::take(&mut self.lecturas_eventos);
            let acl = core::mem::take(&mut self.lecturas_acl);
            self.soltar(self.eventos.direccion, eventos);
            self.soltar(self.acl_entrada, acl);
        }
        self.cargador = orden;
        self.de_eventos.vaciar();
        self.de_acl = Reensamblador::nuevo(if orden.is_some() { TipoHci::Evento } else { TipoHci::Acl });
    }

    /// Parado y en el cargador: se leen a la vez los dos puntos.
    fn esperar_cargador(&mut self, plazo_ms: u32) -> Result<Option<PaqueteHci>, Fallo> {
        let fin = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(1_000_000));
        loop {
            if let Some(p) = self.llegados.pop_front() {
                return Ok(Some(p));
            }
            self.leer_eventos()?;
            self.leer_acl()?;
            for numero in [AVISO_EVENTO, AVISO_ACL] {
                let lista =
                    if numero == AVISO_EVENTO { &mut self.lecturas_eventos } else { &mut self.lecturas_acl };
                // Se terminan en el orden en que se encolaron.
                let Some(&id) = lista.first() else { continue };
                let resultado = self.aparato.recoger(id);
                if matches!(&resultado, Err(e) if e.causa == Causa::Lleno) {
                    continue;
                }
                lista.remove(0);
                let t = resultado.map_err(|e| e.en("leer del cargador"))?;
                let de = if numero == AVISO_EVENTO { &mut self.de_eventos } else { &mut self.de_acl };
                de.agregar(t.datos.get(..t.largo).unwrap_or_default(), &mut self.llegados);
            }
            if monotonico() >= fin {
                return Ok(self.llegados.pop_front());
            }
            espera::pausa_ms(1);
        }
    }

    /// El aparato, para lo de fabricante de la preparación (control, bulk).
    pub fn aparato(&mut self) -> &mut dyn AparatoUsb {
        self.aparato.as_mut()
    }

    /// Los puntos bulk `(entrada, salida)`, por donde algunos chips reciben su
    /// firmware.
    pub fn puntos_bulk(&self) -> (u8, u8) {
        (self.acl_entrada, self.acl_salida)
    }

    /// Manda una orden con otro pedido de control que el estándar (algunos
    /// fabricantes).
    pub fn control(&self, pedido: Pedido, datos: &[u8]) -> Result<(), Fallo> {
        self.aparato.control_salida(pedido, datos, PLAZO_MS)
    }

    fn pedir_lectura(&mut self, punto: u8, que: Transferencia, aviso: u32) -> Result<u64, Fallo> {
        self.aparato.encolar(punto, que, &self.avisos, aviso)
    }

    fn leer_eventos(&mut self) -> Result<(), Fallo> {
        while self.lecturas_eventos.len() < LECTURAS {
            let largo = usize::from(self.eventos.paquete_maximo.max(16));
            let id = self.pedir_lectura(self.eventos.direccion, Transferencia::Leer(largo), AVISO_EVENTO)?;
            self.lecturas_eventos.push(id);
        }
        Ok(())
    }

    fn leer_acl(&mut self) -> Result<(), Fallo> {
        while self.lecturas_acl.len() < LECTURAS {
            let id = self.pedir_lectura(self.acl_entrada, Transferencia::Leer(LARGO_ACL), AVISO_ACL)?;
            self.lecturas_acl.push(id);
        }
        Ok(())
    }

    fn leer_voz(&mut self) -> Result<(), Fallo> {
        let Some(v) = &self.voz else { return Ok(()) };
        let (punto, paquete) = (v.entrada, u32::try_from(v.paquete).unwrap_or(0));
        while self.lecturas_voz.len() < 2 {
            let id = self.pedir_lectura(punto, Transferencia::LeerIsocrona(vec![paquete; TRAMAS]), AVISO_VOZ)?;
            self.lecturas_voz.push(id);
        }
        Ok(())
    }

    /// Cancela y recoge las encoladas de un punto.
    fn soltar(&mut self, punto: u8, ids: Vec<u64>) {
        if ids.is_empty() {
            return;
        }
        let _ = self.aparato.cancelar(punto);
        for id in ids {
            // Se espera poco: un aparato quitado no las termina.
            let _ = espera::hasta(100_000, || !matches!(self.aparato.recoger(id), Err(e) if e.causa == Causa::Lleno));
        }
    }

    fn cerrar_voz(&mut self) {
        let lecturas = core::mem::take(&mut self.lecturas_voz);
        let envios = core::mem::take(&mut self.envios_voz);
        if let Some(v) = self.voz.take() {
            self.soltar(v.entrada, lecturas);
            self.soltar(v.salida, envios);
            let _ = self.aparato.alternar(v.interfaz, 0);
        }
        self.de_voz.vaciar();
    }

    /// Un fallo en una lectura: se despeja el punto y se cuenta.
    fn fallo_de_lectura(&mut self, punto: u8, que: &str, e: Fallo) {
        if self.aparato.ausente() || e.causa == Causa::Ausente {
            self.ausente = true;
            return;
        }
        if e.causa == Causa::Rechazado {
            let _ = self.aparato.despejar(punto);
        }
        self.errores = self.errores.saturating_add(1);
        if self.errores == ERRORES_SEGUIDOS {
            self.averia = Some(format!("{ERRORES_SEGUIDOS} errores seguidos leyendo {que}: {}", e.texto));
        }
    }

    fn entregar(&mut self) -> Novedades {
        Novedades { paquetes: self.llegados.drain(..).collect(), averia: self.averia.take() }
    }

    fn atender_lectura(&mut self, numero: u32, id: u64) {
        let lista = match numero {
            AVISO_EVENTO => &mut self.lecturas_eventos,
            AVISO_ACL => &mut self.lecturas_acl,
            _ => &mut self.lecturas_voz,
        };
        let Some(lugar) = lista.iter().position(|&x| x == id) else { return };
        lista.swap_remove(lugar);
        let resultado = self.aparato.recoger(id);
        let (punto, que) = match numero {
            AVISO_EVENTO => (self.eventos.direccion, "eventos"),
            AVISO_ACL => (self.acl_entrada, "ACL"),
            _ => (self.voz.as_ref().map_or(0, |v| v.entrada), "voz"),
        };
        match resultado {
            Ok(t) => {
                self.errores = 0;
                if numero == AVISO_VOZ {
                    for p in &t.paquetes {
                        let inicio = usize::try_from(p.desplazamiento).unwrap_or(usize::MAX);
                        let fin = inicio.saturating_add(usize::try_from(p.largo).unwrap_or(0));
                        match t.datos.get(inicio..fin) {
                            Some(trozo) if p.bien => self.de_voz.agregar(trozo, &mut self.llegados),
                            // Un trozo perdido descuadra el paquete a medias.
                            _ => self.de_voz.vaciar(),
                        }
                    }
                } else if let Some(trozo) = t.datos.get(..t.largo) {
                    let r = if numero == AVISO_EVENTO { &mut self.de_eventos } else { &mut self.de_acl };
                    r.agregar(trozo, &mut self.llegados);
                }
            }
            Err(e) => {
                match numero {
                    AVISO_EVENTO => self.de_eventos.vaciar(),
                    AVISO_ACL => self.de_acl.vaciar(),
                    _ => self.de_voz.vaciar(),
                }
                self.fallo_de_lectura(punto, que, e);
            }
        }
        if !self.arrancado || self.ausente || self.errores >= ERRORES_SEGUIDOS {
            return;
        }
        let r = match numero {
            AVISO_EVENTO => self.leer_eventos(),
            AVISO_ACL => self.leer_acl(),
            _ => self.leer_voz(),
        };
        if let Err(e) = r {
            self.averia = Some(format!("no se pudo volver a leer {que}: {}", e.texto));
        }
    }

    fn enviar_voz(&mut self, datos: &[u8]) -> Result<(), ErrorEnvio> {
        let Some(v) = &self.voz else { return Err(ErrorEnvio::NoSoportado) };
        if self.envios_voz.len() >= VOZ_EN_VUELO {
            return Err(ErrorEnvio::Lleno);
        }
        let largos: Vec<u32> = datos.chunks(v.paquete.max(1)).map(|c| u32::try_from(c.len()).unwrap_or(0)).collect();
        let punto = v.salida;
        let id = self
            .aparato
            .encolar(punto, Transferencia::EscribirIsocrona(datos.to_vec(), largos), &self.avisos, AVISO_VOZ_ENVIADA)
            .map_err(|_| ErrorEnvio::Ausente)?;
        self.envios_voz.push(id);
        Ok(())
    }
}

impl Enlace for Usb {
    fn transporte(&self) -> Transporte {
        Transporte::Usb
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades { voz: self.interfaz_voz.is_some(), iso: true, despierta: true }
    }

    fn enviar(&mut self, clase: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio> {
        if self.ausente {
            return Err(ErrorEnvio::Ausente);
        }
        if self.suspendido {
            return Err(ErrorEnvio::Suspendido);
        }
        let error = |e: Fallo| match e.causa {
            Causa::Lleno => ErrorEnvio::Lleno,
            _ => ErrorEnvio::Ausente,
        };
        match clase {
            TipoHci::Orden => {
                if self.cargador.is_some_and(|o| datos.starts_with(&o.to_le_bytes())) {
                    return self.aparato.escribir(self.acl_salida, datos, PLAZO_MS).map_err(error);
                }
                let pedido = Pedido { tipo: tipo::CLASE | tipo::APARATO, pedido: 0, valor: 0, indice: 0 };
                self.aparato.control_salida(pedido, datos, PLAZO_MS).map_err(error)
            }
            TipoHci::Acl | TipoHci::Iso => {
                // Parado no llegan avisos: se escribe esperando.
                if !self.arrancado {
                    return self.aparato.escribir(self.acl_salida, datos, PLAZO_MS).map_err(error);
                }
                if self.envios.len() >= EN_VUELO {
                    return Err(ErrorEnvio::Lleno);
                }
                let punto = self.acl_salida;
                let id = self
                    .aparato
                    .encolar(punto, Transferencia::Escribir(datos.to_vec(), true), &self.avisos, AVISO_ENVIADO)
                    .map_err(error)?;
                self.envios.push(id);
                Ok(())
            }
            TipoHci::Sco => self.enviar_voz(datos),
            TipoHci::Evento => Err(ErrorEnvio::Medida),
        }
    }

    fn esperar(&mut self, plazo_ms: u32) -> Result<Option<PaqueteHci>, Fallo> {
        if let Some(p) = self.llegados.pop_front() {
            return Ok(Some(p));
        }
        if self.cargador.is_some() {
            return self.esperar_cargador(plazo_ms);
        }
        let mut bufer = vec![0u8; usize::from(self.eventos.paquete_maximo.max(16))];
        match self.aparato.leer(self.eventos.direccion, &mut bufer, plazo_ms) {
            Ok(n) => {
                if let Some(trozo) = bufer.get(..n) {
                    self.de_eventos.agregar(trozo, &mut self.llegados);
                }
                Ok(self.llegados.pop_front())
            }
            Err(e) if e.causa == Causa::PlazoVencido => Ok(None),
            Err(e) => Err(e.en("leer un evento")),
        }
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.arrancado = true;
        self.errores = 0;
        self.averia = None;
        self.leer_eventos()?;
        self.leer_acl()?;
        // Lo que se juntó mientras estaba parado sale en la primera atención.
        if !self.llegados.is_empty() {
            self.avisos.avisar(0, [0; 4])?;
        }
        Ok(())
    }

    fn detener(&mut self) {
        self.arrancado = false;
        self.cerrar_voz();
        let eventos = core::mem::take(&mut self.lecturas_eventos);
        let acl = core::mem::take(&mut self.lecturas_acl);
        let envios = core::mem::take(&mut self.envios);
        self.soltar(self.eventos.direccion, eventos);
        self.soltar(self.acl_entrada, acl);
        self.soltar(self.acl_salida, envios);
        self.de_eventos.vaciar();
        self.de_acl.vaciar();
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let id = paquete.datos[0];
        match numero {
            AVISO_EVENTO | AVISO_ACL | AVISO_VOZ => self.atender_lectura(numero, id),
            AVISO_ENVIADO | AVISO_VOZ_ENVIADA => {
                let lista = if numero == AVISO_ENVIADO { &mut self.envios } else { &mut self.envios_voz };
                if let Some(lugar) = lista.iter().position(|&x| x == id) {
                    lista.swap_remove(lugar);
                    if let Err(e) = self.aparato.recoger(id) {
                        if self.aparato.ausente() {
                            self.ausente = true;
                        } else if numero == AVISO_ENVIADO {
                            // Un ACL perdido deja la cuenta de créditos torcida.
                            if e.causa == Causa::Rechazado {
                                let _ = self.aparato.despejar(self.acl_salida);
                            }
                            self.averia = Some(format!("se perdió un paquete al enviarlo: {}", e.texto));
                        }
                    }
                }
            }
            AVISO_RETIRO => self.ausente = true,
            _ => {}
        }
        self.entregar()
    }

    fn voz(&mut self, conexiones: u8, formato: FormatoVoz) -> Result<(), Fallo> {
        self.cerrar_voz();
        if conexiones == 0 {
            return Ok(());
        }
        let Some(numero) = self.interfaz_voz else {
            return Err(Fallo::no_soportado("la voz: el adaptador no tiene la interfaz isócrona"));
        };
        let interfaces = self.aparato.interfaces();
        let existe = |a: u8| interfaces.iter().any(|i| i.numero == numero && i.alternativa == a);
        // Volumen 4, parte B, tabla 2.1: la alternativa según canales y muestra.
        let n = conexiones.min(3);
        let alternativa = match formato {
            FormatoVoz::Cvsd8 => n,
            FormatoVoz::Cvsd16 => [2, 4, 5][usize::from(n - 1)],
            FormatoVoz::Transparente if existe(6) => 6,
            FormatoVoz::Transparente => 1,
        };
        let elegida = interfaces
            .iter()
            .find(|i| i.numero == numero && i.alternativa == alternativa)
            .ok_or_else(|| Fallo::no_soportado(&format!("la alternativa {alternativa} de voz en este adaptador")))?;
        let (Some(entrada), Some(salida)) =
            (elegida.punto(TipoPunto::Isocrono, true), elegida.punto(TipoPunto::Isocrono, false))
        else {
            return Err(Fallo::protocolo(format!("la alternativa {alternativa} de voz no tiene los dos puntos")));
        };
        let voz = Voz {
            interfaz: numero,
            entrada: entrada.direccion,
            salida: salida.direccion,
            paquete: entrada.bytes_por_intervalo().max(1),
        };
        self.aparato.alternar(numero, alternativa)?;
        self.voz = Some(voz);
        self.leer_voz()
    }

    fn suspender(&mut self, despertar: bool) -> Vec<String> {
        let mut notas = Vec::new();
        if despertar {
            // Las lecturas quedan encoladas: lo que el chip mande al despertar
            // no se pierde.
            self.cerrar_voz();
            self.arrancado = false;
        } else {
            self.detener();
        }
        if let Err(e) = self.aparato.suspender(despertar) {
            notas.push(e.texto);
        }
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<(), Fallo> {
        self.aparato.reanudar()?;
        self.suspendido = false;
        self.arrancar()
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.llegados.clear();
        self.aparato.reiniciar()?;
        if let Some(n) = self.interfaz_voz {
            let _ = self.aparato.alternar(n, 0);
        }
        Ok(())
    }

    fn ausente(&self) -> bool {
        self.ausente || self.aparato.ausente()
    }

    fn describir(&self) -> String {
        format!(
            "USB {:04x}:{:04x} en {}",
            self.aparato.fabricante(),
            self.aparato.producto(),
            self.aparato.ruta()
        )
    }
}
