//! El perfil `objetos`: OBEX sobre RFCOMM. Desde aquí se mandan archivos (OPP),
//! se exploran (FTP) y se bajan la agenda (PBAP) y los mensajes (MAP); y,
//! mientras la persona lo pide, se recibe lo que un aparato empuje o se le
//! comparte una carpeta. Lo que se lee y escribe va por la conexión con
//! `archivos` de quien lo pidió.

mod cliente;
mod disco;
mod obex;
mod servidor;
mod xml;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use archivos_cliente::Cliente as Archivos;
use biblioteca::Canal;
use biblioteca::canal::ManijaRecibida;
use biblioteca::interfaz::TipoObjeto;
use bluetooth_pila::Suceso;
use bluetooth_pila::datos::{Direccion, Lector, Uuid};
use bluetooth_pila::sdp::{ATRIBUTO_CLASES, ATRIBUTO_NOMBRE, ATRIBUTO_PERFILES, Elemento, Registro, UUID_L2CAP};

use self::cliente::{Servicio, Tarea, Trabajo};
use self::disco::{Buzon, Encargo, Informe, Receptor, Vista};
use self::servidor::{CANAL_ARCHIVOS, CANAL_ENVIO, Recepcion, Sesion};
use super::registros;
use crate::objetos::{Estado, PERFIL, op};
use crate::perfil::{Contexto, Perfil};
use crate::protocolo;

/// Las clases de servicio que se buscan en el otro.
const ENVIO: u16 = 0x1105;
const ARCHIVOS: u16 = 0x1106;
const AGENDA_CLIENTE: u16 = 0x112e;
const AGENDA: u16 = 0x112f;
const AGENDA_PERFIL: u16 = 0x1130;
const MENSAJES: u16 = 0x1132;

fn clase(s: Servicio) -> u16 {
    match s {
        Servicio::Envio => ENVIO,
        Servicio::Archivos => ARCHIVOS,
        Servicio::Agenda => AGENDA,
        Servicio::Mensajes => MENSAJES,
    }
}

/// La conexión con `archivos` adjunta a un pedido.
fn canal_recibido(manijas: Vec<ManijaRecibida>) -> Result<Canal, String> {
    let m = manijas.into_iter().next().ok_or_else(|| String::from("falta el canal de archivos"))?;
    if m.tipo != Some(TipoObjeto::Canal) {
        return Err(String::from("lo adjunto no es un canal"));
    }
    Ok(Canal::desde_manija(m.manija))
}

#[derive(Default)]
pub struct Objetos {
    /// Canal de RFCOMM de cada servicio de cada aparato.
    canales: BTreeMap<(Direccion, u16), u8>,
    trabajos: BTreeMap<Direccion, Encargo>,
    recepciones: BTreeMap<Direccion, Receptor>,
    /// Por donde informan los hilos del disco.
    buzon: Option<Buzon>,
    /// El último número dado a un trabajo, una recepción o una sesión.
    numero: u64,
}

fn registros_propios() -> [Registro; 3] {
    let u = Uuid::de16;
    let mut envio = Registro::rfcomm(&[u(ENVIO)], CANAL_ENVIO, "OBEX Object Push", Some((u(ENVIO), 0x0100)));
    // Se admite cualquier clase de objeto.
    envio.0.insert(0x0303, Elemento::Secuencia(vec![Elemento::u8(0xff)]));
    let archivos = Registro::rfcomm(&[u(ARCHIVOS)], CANAL_ARCHIVOS, "OBEX File Transfer", Some((u(ARCHIVOS), 0x0100)));
    // El cliente de agenda no escucha en ningún canal.
    let mut agenda = Registro::default();
    agenda.0.insert(ATRIBUTO_CLASES, Elemento::Secuencia(vec![Elemento::Uuid(u(AGENDA_CLIENTE))]));
    let perfil = Elemento::Secuencia(vec![Elemento::Uuid(u(AGENDA_PERFIL)), Elemento::u16(0x0101)]);
    agenda.0.insert(ATRIBUTO_PERFILES, Elemento::Secuencia(vec![perfil]));
    agenda.0.insert(ATRIBUTO_NOMBRE, Elemento::Texto(b"Phonebook Access PCE".to_vec()));
    [envio, archivos, agenda]
}

impl Objetos {
    /// Abre el canal del trabajo de un aparato si ya se sabe cuál es y hay
    /// conexión.
    fn abrir(&mut self, ctx: &mut Contexto, d: Direccion) {
        let Some(t) = self.trabajos.get_mut(&d).filter(|t| !t.terminado && !t.pedido) else { return };
        let Some(&canal) = self.canales.get(&(d, clase(t.servicio))) else { return };
        match ctx.pila.rfcomm_abrir(d, canal, ctx.ahora) {
            Ok(()) => {
                t.canal = canal;
                t.pedido = true;
            }
            // Sin conexión todavía: se reintenta al conectar.
            Err(e) => t.texto = String::from(e),
        }
    }

    fn pedir_tarea(
        &mut self,
        ctx: &mut Contexto,
        d: Direccion,
        tarea: &Tarea,
        manijas: Vec<ManijaRecibida>,
    ) -> Result<(), String> {
        if self.trabajos.get(&d).is_some_and(|t| !t.terminado) {
            return Err(String::from("ya hay un trabajo en curso con ese aparato"));
        }
        let archivos = Archivos::nuevo(canal_recibido(manijas)?);
        let trabajo = Trabajo::nuevo(tarea)?;
        self.numero += 1;
        let encargo = Encargo::nuevo(tarea.servicio(), trabajo, archivos, self.numero, ctx.ahora)?;
        self.trabajos.insert(d, encargo);
        ctx.pila.conectar(d, ctx.ahora);
        self.abrir(ctx, d);
        // Sin emparejar, nadie pregunta por sus servicios: se pregunta aquí.
        if self.trabajos.get(&d).is_some_and(|t| !t.pedido) {
            let _ = ctx.pila.consultar(d, UUID_L2CAP, ctx.ahora);
        }
        Ok(())
    }

    fn estado(&self, d: Direccion) -> Estado {
        if let Some(r) = self.recepciones.get(&d) {
            return Estado { ocupado: !r.fallida, texto: r.texto.clone() };
        }
        match self.trabajos.get(&d) {
            Some(t) => Estado { ocupado: !t.terminado, texto: t.texto.clone() },
            None => Estado::default(),
        }
    }

    fn dejar(&mut self, ctx: &mut Contexto, d: Direccion) {
        let Some(mut r) = self.recepciones.remove(&d) else { return };
        for &dlci in r.sesiones.keys() {
            ctx.pila.rfcomm_cerrar(d, dlci, ctx.ahora);
        }
        r.cerrar_todo();
    }

    fn fallar(&mut self, ctx: &mut Contexto, d: Direccion, texto: &str) {
        if let (Some(t), Some(b)) = (self.trabajos.get_mut(&d), &self.buzon) {
            t.fallar(ctx, b, d, texto);
        }
    }

    /// Lo que un hilo del disco terminó de hacer.
    fn informado(&mut self, ctx: &mut Contexto, i: Informe) {
        let d = i.de;
        if let Some(t) = self.trabajos.get_mut(&d).filter(|t| t.numero == i.numero) {
            t.en_vuelo = t.en_vuelo.saturating_sub(1);
            t.bytes = t.bytes.saturating_sub(i.bytes);
            t.plazo = ctx.ahora.saturating_add(cliente::PLAZO);
            t.texto = i.texto;
            if t.terminado {
                return;
            }
            let mut fallo = None;
            if let Some(dlci) = t.dlci {
                fallo = i.paquetes.iter().try_for_each(|p| ctx.pila.rfcomm_enviar(d, dlci, p, ctx.ahora)).err();
            }
            if let Some(f) = fallo {
                self.fallar(ctx, d, f);
            } else if i.terminado {
                t.terminado = true;
                if let Some(dlci) = t.dlci {
                    ctx.pila.rfcomm_cerrar(d, dlci, ctx.ahora);
                }
            }
            return;
        }
        let Some(r) = self.recepciones.get_mut(&d) else { return };
        if r.numero == i.numero {
            // La carpeta no sirve.
            if let Some(t) = i.fallo {
                r.fallida = true;
                r.texto = t;
                for &dlci in r.sesiones.keys() {
                    ctx.pila.rfcomm_cerrar(d, dlci, ctx.ahora);
                }
                r.cerrar_todo();
            }
            return;
        }
        let Some((&dlci, v)) = r.sesiones.iter_mut().find(|(_, v)| v.numero == i.numero) else { return };
        v.en_vuelo = v.en_vuelo.saturating_sub(1);
        v.bytes = v.bytes.saturating_sub(i.bytes);
        v.plazo = i.a_medias.then(|| ctx.ahora.saturating_add(servidor::PLAZO));
        r.texto = i.texto;
        let enviado = i.paquetes.iter().try_for_each(|p| ctx.pila.rfcomm_enviar(d, dlci, p, ctx.ahora));
        if let Some(t) = i.fallo.or_else(|| enviado.err().map(String::from)) {
            ctx.avisos.push(format!("{d}: {t}"));
            ctx.pila.rfcomm_cerrar(d, dlci, ctx.ahora);
            r.cerrar_sesion(dlci);
        }
    }
}

impl Perfil for Objetos {
    fn nombre(&self) -> &'static str {
        PERFIL
    }

    fn instalar(&mut self, ctx: &mut Contexto) {
        for r in registros_propios() {
            ctx.pila.publicar(r);
        }
        ctx.pila.rfcomm_ofrecer(CANAL_ENVIO);
        ctx.pila.rfcomm_ofrecer(CANAL_ARCHIVOS);
    }

    fn conectado(&mut self, ctx: &mut Contexto, d: Direccion) {
        if self.trabajos.get(&d).is_some_and(|t| !t.terminado && !t.pedido) {
            self.abrir(ctx, d);
            let _ = ctx.pila.consultar(d, UUID_L2CAP, ctx.ahora);
        }
    }

    fn desconectado(&mut self, ctx: &mut Contexto, d: Direccion) {
        self.fallar(ctx, d, "se perdió la conexión");
        if let Some(r) = self.recepciones.get_mut(&d) {
            r.cerrar_todo();
        }
    }

    fn observar(&mut self, puerto: &biblioteca::Puerto, base: u64) {
        if self.buzon.is_none() {
            self.buzon = disco::buzon(puerto, base);
        }
    }

    fn listo(&mut self, ctx: &mut Contexto, _ficha: u64) {
        let Some(b) = &self.buzon else { return };
        let informes = core::mem::take(&mut b.tomar().0);
        for i in informes {
            self.informado(ctx, i);
        }
    }

    fn servicios(&mut self, ctx: &mut Contexto, d: Direccion, lista: &[Registro]) {
        for c in [ENVIO, ARCHIVOS, AGENDA, MENSAJES] {
            if let Some(canal) = registros::de_clase(lista, c).and_then(registros::canal_rfcomm) {
                self.canales.insert((d, c), canal);
            }
        }
        if let Some(t) = self.trabajos.get(&d).filter(|t| !t.terminado && !t.pedido) {
            if self.canales.contains_key(&(d, clase(t.servicio))) {
                self.abrir(ctx, d);
            } else {
                let texto = format!("ese aparato no ofrece {}", t.servicio.nombre());
                self.fallar(ctx, d, &texto);
            }
        }
    }

    fn suceso(&mut self, ctx: &mut Contexto, s: &Suceso) -> bool {
        match s {
            Suceso::RfcommAbierto { de, canal, dlci, entrante: true } => {
                if !matches!(*canal, CANAL_ENVIO | CANAL_ARCHIVOS) {
                    return false;
                }
                match (self.recepciones.get_mut(de).filter(|r| !r.fallida), &self.buzon) {
                    (Some(r), Some(_)) => {
                        self.numero += 1;
                        r.sesiones.insert(*dlci, Vista::nueva(self.numero));
                        let (dlci, ftp) = (*dlci, *canal == CANAL_ARCHIVOS);
                        r.abrir_sesion(dlci, Sesion::nueva(ftp));
                    }
                    _ => {
                        ctx.pila.rfcomm_cerrar(*de, *dlci, ctx.ahora);
                        ctx.avisos.push(format!("{de} quiere mandar o ver archivos: hay que pedir antes recibirlos"));
                    }
                }
                true
            }
            Suceso::RfcommAbierto { de, canal, dlci, entrante: false } => {
                let Some(t) = self.trabajos.get_mut(de) else { return false };
                if t.terminado || !t.pedido || t.dlci.is_some() || t.canal != *canal {
                    return false;
                }
                if let Some(b) = &self.buzon {
                    t.abierto(ctx, b, *de, *dlci);
                }
                true
            }
            Suceso::RfcommDatos { de, dlci, datos } => {
                let Some(b) = self.buzon.clone() else { return false };
                let b = &b;
                if let Some(t) = self.trabajos.get_mut(de).filter(|t| !t.terminado && t.dlci == Some(*dlci)) {
                    if !t.datos(b, *de, datos) {
                        self.fallar(ctx, *de, "el aparato mandó sin esperar respuesta");
                    }
                    return true;
                }
                let Some(r) = self.recepciones.get_mut(de).filter(|r| r.sesiones.contains_key(dlci)) else { return false };
                if !r.datos(b, *de, *dlci, datos) {
                    ctx.avisos.push(format!("{de}: mandó sin esperar respuesta"));
                    ctx.pila.rfcomm_cerrar(*de, *dlci, ctx.ahora);
                    r.cerrar_sesion(*dlci);
                }
                true
            }
            Suceso::RfcommCerrado { de, dlci } => {
                if let Some(t) = self.trabajos.get_mut(de).filter(|t| !t.terminado && t.pedido)
                    && (t.dlci == Some(*dlci) || (t.dlci.is_none() && t.canal == *dlci >> 1))
                {
                    t.dlci = None;
                    self.fallar(ctx, *de, "el aparato cerró el canal");
                    return true;
                }
                let Some(r) = self.recepciones.get_mut(de).filter(|r| r.sesiones.contains_key(dlci)) else { return false };
                r.cerrar_sesion(*dlci);
                true
            }
            _ => false,
        }
    }

    fn pedir(
        &mut self,
        ctx: &mut Contexto,
        d: Direccion,
        datos: &[u8],
        manijas: Vec<ManijaRecibida>,
    ) -> Result<Vec<u8>, String> {
        let mut l = Lector::nuevo(datos);
        let que = l.u8().ok_or_else(|| String::from("pedido vacío"))?;
        let textos: Vec<String> = core::iter::from_fn(|| protocolo::texto(&mut l)).collect();
        let uno = |i: usize| textos.get(i).map(String::as_str).ok_or_else(|| String::from("pedido incompleto"));
        let tarea = match que {
            op::ESTADO => return Ok(self.estado(d).escribir()),
            op::CANCELAR => {
                self.fallar(ctx, d, "cancelado");
                return Ok(Vec::new());
            }
            op::DEJAR => {
                self.dejar(ctx, d);
                return Ok(Vec::new());
            }
            op::RECIBIR => {
                let archivos = Archivos::nuevo(canal_recibido(manijas)?);
                let carpeta = String::from(uno(0)?);
                let Some(b) = &self.buzon else { return Err(String::from("sin cómo atender al disco")) };
                self.numero += 1;
                let r = Receptor::nuevo(b, d, Recepcion::nueva(carpeta), archivos, self.numero)?;
                self.dejar(ctx, d);
                self.trabajos.remove(&d);
                self.recepciones.insert(d, r);
                return Ok(Vec::new());
            }
            op::ENVIAR => Tarea::Enviar(&textos),
            op::LISTAR => Tarea::Listar(uno(0)?),
            op::BAJAR => Tarea::Bajar(uno(0)?, uno(1)?),
            op::SUBIR => Tarea::Subir(uno(0)?, uno(1)?),
            op::BORRAR => Tarea::Borrar(uno(0)?),
            op::CARPETA => Tarea::Carpeta(uno(0)?),
            op::AGENDA => Tarea::Agenda(uno(0)?, uno(1)?),
            op::MENSAJES => Tarea::Mensajes(uno(0)?),
            op::MENSAJE => Tarea::Mensaje(uno(0)?, uno(1)?),
            _ => return Err(String::from("pedido desconocido")),
        };
        self.pedir_tarea(ctx, d, &tarea, manijas)?;
        Ok(Vec::new())
    }

    fn plazo(&self) -> Option<i64> {
        let trabajos = self.trabajos.values().filter_map(Encargo::plazo);
        let sesiones = self.recepciones.values().flat_map(|r| r.sesiones.values().filter_map(Vista::plazo));
        trabajos.chain(sesiones).min()
    }

    fn tic(&mut self, ctx: &mut Contexto) {
        let vencidos: Vec<Direccion> =
            self.trabajos.iter().filter(|(_, t)| t.plazo().is_some_and(|p| ctx.ahora >= p)).map(|(&d, _)| d).collect();
        for d in vencidos {
            self.fallar(ctx, d, "el aparato no contestó a tiempo");
        }
        for (&d, r) in &mut self.recepciones {
            let vencidas: Vec<u8> = r.sesiones.iter().filter(|(_, v)| v.plazo().is_some_and(|p| ctx.ahora >= p)).map(|(&k, _)| k).collect();
            for dlci in vencidas {
                ctx.pila.rfcomm_cerrar(d, dlci, ctx.ahora);
                r.cerrar_sesion(dlci);
            }
        }
    }
}
