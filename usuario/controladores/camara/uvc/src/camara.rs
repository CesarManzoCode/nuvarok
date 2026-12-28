//! El controlador de una función de video: su interfaz de control, sus flujos
//! (una cámara por cada uno), los avisos de estado y la energía.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::usb::{AparatoUsb, Punto, TipoPunto, Transferencia};
use controlador::familias::camara::{
    Abierto, Bufer, ClaseSensor, Consulta, Control, ControladorCamara, Extension, Formato, InfoCamara, InfoControl, Pedido,
    Posicion, Suceso,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, espera};

use crate::controles::{self, Mando, Peticiones};
use crate::descriptores;
use crate::flujo::Flujo;
use crate::rarezas;

const AVISO_ESTADO: u32 = 1;
const AVISO_RETIRO: u32 = 2;
/// Desde este, uno por flujo.
const AVISO_FLUJO: u32 = 16;
const MAX_FLUJOS: usize = 8;

/// El punto de interrupción de estado (2.4.2.2).
struct Estado {
    punto: Punto,
    id: Option<u64>,
    errores: u32,
}

struct Camara {
    flujo: Flujo,
    mandos: Vec<Mando>,
    cadena: Vec<u8>,
}

pub struct Uvc {
    aparato: Box<dyn AparatoUsb>,
    avisos: Avisos,
    diario: Diario,
    control: descriptores::Control,
    interfaz: u8,
    camaras: Vec<Camara>,
    estado: Option<Estado>,
    rarezas: u32,
    nombre: String,
    ausente: bool,
}

impl Uvc {
    pub fn abrir(mut aparato: Box<dyn AparatoUsb>, avisos: Avisos, mut diario: Diario) -> Result<Uvc, Fallo> {
        let rareza = rarezas::de(aparato.fabricante(), aparato.producto());
        let interfaces = aparato.interfaces();
        let primera = interfaces
            .iter()
            .find(|i| i.alternativa == 0)
            .ok_or_else(|| Fallo::protocolo("la función no tiene interfaces"))?;
        let interfaz = primera.numero;
        let mut control = descriptores::Control::leer(primera.descriptores());
        if control.version == 0 {
            return Err(Fallo::protocolo("la interfaz de control no tiene cabecera de clase de video"));
        }
        if let Some(v) = rareza.version {
            control.version = v;
        }
        let estado = primera.punto(TipoPunto::Interrupcion, true).map(|&punto| Estado { punto, id: None, errores: 0 });
        diario.anotar(format!(
            "clase de video {}.{:02x}, {} entidades, flujos en las interfaces {:?}",
            control.version >> 8,
            control.version & 0xff,
            control.entidades.len(),
            control.flujos
        ));
        for &n in &control.flujos {
            if !aparato.interfaces().iter().any(|i| i.numero == n)
                && let Err(e) = aparato.tomar_interfaz(n)
            {
                diario.avisar(format!("no se pudo tomar la interfaz de flujo {n}: {e}"));
            }
        }
        let interfaces = aparato.interfaces();
        let mut camaras = Vec::new();
        for &n in control.flujos.iter().take(MAX_FLUJOS) {
            let Some(base) = interfaces.iter().find(|i| i.numero == n && i.alternativa == 0) else { continue };
            let desc = descriptores::Flujo::leer(base.descriptores(), rareza.rarezas);
            // Solo los de entrada tienen un punto hacia el equipo.
            if desc.punto & 0x80 == 0 || desc.formatos.is_empty() {
                diario.anotar(format!("la interfaz {n} no trae formatos de captura que se conozcan"));
                continue;
            }
            let alternativas: Vec<(u8, Punto)> = interfaces
                .iter()
                .filter(|i| i.numero == n)
                .flat_map(|i| i.puntos.iter().filter(|p| p.direccion == desc.punto).map(|p| (i.alternativa, *p)))
                .collect();
            if alternativas.is_empty() {
                diario.avisar(format!("la interfaz {n} no tiene el punto {:#04x} que anuncia", desc.punto));
                continue;
            }
            let cadena = control.cadena(desc.terminal);
            let mandos = controles::de_cadena(&control, &cadena);
            for f in &desc.formatos {
                diario.anotar(format!("interfaz {n}: {} en {} tamaños", f.formato.nombre(), f.cuadros.len()));
            }
            let punto_foto = if desc.metodo_foto == 3 {
                interfaces
                    .iter()
                    .filter(|i| i.numero == n)
                    .flat_map(|i| i.puntos.iter())
                    .find(|p| p.direccion == desc.punto_foto && p.tipo == TipoPunto::Bulk)
                    .copied()
            } else {
                None
            };
            if desc.metodo_foto == 3 && punto_foto.is_none() {
                diario.avisar(format!("la interfaz {n} dice sacar fotos por un punto que no tiene: salen del flujo"));
            }
            let numero = camaras.len() as u8;
            let flujo = Flujo::nuevo(numero, n, desc, alternativas, punto_foto, control.version, rareza.rarezas);
            camaras.push(Camara { flujo, mandos, cadena });
        }
        if camaras.is_empty() {
            return Err(Fallo::no_soportado("una función de video sin ningún flujo de captura conocido"));
        }
        aparato.avisar_retiro(&avisos, AVISO_RETIRO)?;
        let (_, producto, _) = aparato.textos();
        let nombre = if producto.is_empty() {
            format!("cámara USB {:04x}:{:04x}", aparato.fabricante(), aparato.producto())
        } else {
            producto
        };
        let mut uvc = Uvc {
            aparato,
            avisos,
            diario,
            control,
            interfaz,
            camaras,
            estado,
            rarezas: rareza.rarezas,
            nombre,
            ausente: false,
        };
        uvc.escuchar_estado();
        Ok(uvc)
    }

    fn escuchar_estado(&mut self) {
        let Some(e) = &mut self.estado else { return };
        if e.id.is_some() {
            return;
        }
        let largo = usize::from(e.punto.paquete_maximo.max(16));
        match self.aparato.encolar(e.punto.direccion, Transferencia::Leer(largo), &self.avisos, AVISO_ESTADO) {
            Ok(id) => e.id = Some(id),
            Err(f) => self.diario.avisar(format!("sin avisos de la cámara (botón, controles): {f}")),
        }
    }

    fn callar_estado(&mut self) {
        let Some(e) = &mut self.estado else { return };
        if let Some(id) = e.id.take() {
            let _ = self.aparato.cancelar(e.punto.direccion);
            let a = &self.aparato;
            let _ = espera::hasta(100_000, || !matches!(a.recoger(id), Err(e) if e.causa == Causa::Lleno));
        }
    }

    /// Un paquete de estado: botón del flujo o cambio de un control.
    fn estado_recibido(&mut self, d: &[u8], sucesos: &mut Vec<Suceso>) {
        let &[tipo, origen, suceso, ..] = d else { return };
        match tipo & 0x0f {
            // De un flujo: el 0 es su botón.
            2 if suceso == 0 => {
                if let (Some(c), Some(&apretado)) = (self.camaras.iter().find(|c| c.flujo.interfaz == origen), d.get(3)) {
                    sucesos.push(Suceso::Disparador { camara: c.flujo.numero, apretado: apretado != 0 });
                }
            }
            // De una unidad: selector, qué cambió y el valor.
            1 if suceso == 0 => {
                let (Some(&selector), Some(&cambio), Some(valor)) = (d.get(3), d.get(4), d.get(5..)) else { return };
                for c in &mut self.camaras {
                    for m in c.mandos.iter_mut().filter(|m| m.unidad == origen && m.selector() == selector) {
                        if cambio != 0 {
                            m.olvidar();
                            continue;
                        }
                        let Some(v) = m.campo(valor) else { continue };
                        if m.control() == Control::Privacidad {
                            sucesos.push(Suceso::Obturador { camara: c.flujo.numero, cerrado: v != 0 });
                        }
                        sucesos.push(Suceso::Control { camara: c.flujo.numero, control: m.control(), valor: v });
                    }
                }
            }
            _ => {}
        }
    }

    fn atender_estado(&mut self, id: u64, sucesos: &mut Vec<Suceso>) {
        let Some(e) = &mut self.estado else { return };
        if e.id != Some(id) {
            return;
        }
        e.id = None;
        let punto = e.punto.direccion;
        match self.aparato.recoger(id) {
            Ok(t) => {
                e.errores = 0;
                self.estado_recibido(t.datos.get(..t.largo).unwrap_or(&t.datos), sucesos);
            }
            Err(f) => {
                if f.causa == Causa::Rechazado {
                    let _ = self.aparato.despejar(punto);
                }
                e.errores = e.errores.saturating_add(1);
                if e.errores >= 4 {
                    self.diario.avisar(format!("se dejan de oír los avisos de la cámara: {f}"));
                    return;
                }
            }
        }
        self.escuchar_estado();
    }

    fn camara(&mut self, camara: u8) -> Result<&mut Camara, Fallo> {
        self.camaras.get_mut(usize::from(camara)).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "esa cámara no existe"))
    }

    fn mando(&mut self, camara: u8, control: Control) -> Result<(&mut Mando, Peticiones<'_>, u16), Fallo> {
        let version = self.control.version;
        let p = Peticiones { aparato: self.aparato.as_ref(), interfaz: self.interfaz };
        let m = self
            .camaras
            .get_mut(usize::from(camara))
            .and_then(|c| c.mandos.iter_mut().find(|m| m.control() == control))
            .ok_or_else(|| Fallo::no_soportado(&format!("el control {}", control.nombre())))?;
        Ok((m, p, version))
    }

    /// Vuelve a fijar lo que los programas habían fijado.
    fn reponer(&mut self, camara: usize) {
        let version = self.control.version;
        let p = Peticiones { aparato: self.aparato.as_ref(), interfaz: self.interfaz };
        let Some(c) = self.camaras.get_mut(camara) else { return };
        for m in &mut c.mandos {
            if let Some(v) = m.fijado
                && let Err(f) = m.fijar(&p, version, v)
            {
                self.diario.anotar(format!("no se pudo reponer {}: {f}", m.control().nombre()));
            }
        }
    }

    fn extension(&self, camara: u8, unidad: u8) -> Result<(), Fallo> {
        let es = self
            .camaras
            .get(usize::from(camara))
            .is_some_and(|c| controles::extensiones(&self.control, &c.cadena).iter().any(|x| x.unidad == unidad));
        if es { Ok(()) } else { Err(Fallo::nuevo(Causa::Argumento, format!("la unidad {unidad} no es de extensión"))) }
    }
}

fn clase_de(modos: &[controlador::familias::camara::Modo]) -> ClaseSensor {
    if modos.iter().all(|m| m.formato == Formato::Profundidad16) {
        ClaseSensor::Profundidad
    } else if modos.iter().all(|m| matches!(m.formato, Formato::Gris8 | Formato::Gris16 { .. })) {
        ClaseSensor::Infrarrojo
    } else {
        ClaseSensor::Color
    }
}

impl Comun for Uvc {
    fn describir(&self) -> String {
        let mut t = format!(
            "UVC {}.{:02x} {:04x}:{:04x} en {} ({:?}), reloj {} Hz, rarezas {:#x}",
            self.control.version >> 8,
            self.control.version & 0xff,
            self.aparato.fabricante(),
            self.aparato.producto(),
            self.aparato.ruta(),
            self.aparato.velocidad(),
            self.control.reloj,
            self.rarezas
        );
        for c in &self.camaras {
            let f = &c.flujo;
            t.push_str(&format!(
                "\ninterfaz {}: {}, {} cuadros, {} defectuosos, {} sin búfer",
                f.interfaz,
                if f.isocrono() { "isócrono" } else { "masivo" },
                f.cuadros,
                f.defectuosos,
                f.perdidos
            ));
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().iter().map(ToString::to_string).collect()
    }

    fn ausente(&self) -> bool {
        self.ausente || self.aparato.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for c in &mut self.camaras {
            c.flujo.detener(self.aparato.as_mut());
        }
        self.callar_estado();
        if let Err(e) = self.aparato.suspender(false) {
            notas.push(format!("no se pudo suspender el puerto: {e}"));
        } else {
            notas.push(String::from("flujos parados y puerto suspendido"));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        self.aparato.reanudar()?;
        // ¿Sigue contestando como antes?
        let mut codigo = [0u8; 1];
        let p = Peticiones { aparato: self.aparato.as_ref(), interfaz: self.interfaz };
        let vivo = p.leer(0, 0x02, controles::GET_CUR, &mut codigo);
        let retomado = self.rarezas & rarezas::REINICIAR_AL_DESPERTAR != 0 || vivo.is_err();
        if retomado {
            self.aparato.reiniciar()?;
            notas.push(String::from("se reinició el puerto"));
        }
        for i in 0..self.camaras.len() {
            self.reponer(i);
        }
        self.escuchar_estado();
        Ok(Reanudacion { retomado, perdidas: 0, notas })
    }
}

impl ControladorCamara for Uvc {
    fn camaras(&self) -> Vec<InfoCamara> {
        self.camaras
            .iter()
            .map(|c| {
                let modos = c.flujo.modos();
                InfoCamara {
                    nombre: self.nombre.clone(),
                    posicion: Posicion::Desconocida,
                    clase: clase_de(&modos),
                    fotos: c.flujo.fotos(),
                    disparador: c.flujo.desc.disparador,
                    luz: false,
                    obturador: c.mandos.iter().any(|m| m.control() == Control::Privacidad),
                    rotacion: 0,
                    modos,
                }
            })
            .collect()
    }

    fn controles(&mut self, camara: u8) -> Vec<InfoControl> {
        let version = self.control.version;
        let p = Peticiones { aparato: self.aparato.as_ref(), interfaz: self.interfaz };
        let Some(c) = self.camaras.get_mut(usize::from(camara)) else { return Vec::new() };
        let mut lista = Vec::new();
        for m in &mut c.mandos {
            match m.info(&p, version) {
                Ok(i) => lista.push(i),
                Err(f) => self.diario.anotar(format!("control {}: {f}", m.control().nombre())),
            }
        }
        lista
    }

    fn leer_control(&mut self, camara: u8, control: Control) -> Result<i64, Fallo> {
        let (m, p, _) = self.mando(camara, control)?;
        m.leer(&p)
    }

    fn fijar_control(&mut self, camara: u8, control: Control, valor: i64) -> Result<(), Fallo> {
        let (m, p, version) = self.mando(camara, control)?;
        m.fijar(&p, version, valor)
    }

    fn extensiones(&mut self, camara: u8) -> Vec<Extension> {
        self.camaras.get(usize::from(camara)).map_or_else(Vec::new, |c| controles::extensiones(&self.control, &c.cadena))
    }

    fn consultar_extension(&mut self, camara: u8, unidad: u8, selector: u8, consulta: Consulta) -> Result<Vec<u8>, Fallo> {
        self.extension(camara, unidad)?;
        let p = Peticiones { aparato: self.aparato.as_ref(), interfaz: self.interfaz };
        controles::consultar(&p, unidad, selector, consulta)
    }

    fn fijar_extension(&mut self, camara: u8, unidad: u8, selector: u8, datos: &[u8]) -> Result<(), Fallo> {
        self.extension(camara, unidad)?;
        Peticiones { aparato: self.aparato.as_ref(), interfaz: self.interfaz }.fijar(unidad, selector, datos)
    }

    fn preparar(&mut self, camara: u8, pedido: &Pedido) -> Result<Abierto, Fallo> {
        let c = self.camaras.get_mut(usize::from(camara)).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "esa cámara no existe"))?;
        let p = Peticiones { aparato: self.aparato.as_ref(), interfaz: c.flujo.interfaz };
        c.flujo.preparar(&p, pedido)
    }

    fn iniciar(&mut self, camara: u8, buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo> {
        let c = self.camaras.get_mut(usize::from(camara)).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "esa cámara no existe"))?;
        c.flujo.iniciar(self.aparato.as_mut(), &self.avisos, AVISO_FLUJO + u32::from(camara), buferes)?;
        if self.rarezas & rarezas::REPONER_CONTROLES != 0 {
            self.reponer(usize::from(camara));
        }
        Ok(())
    }

    fn devolver(&mut self, camara: u8, indice: u32) {
        if let Ok(c) = self.camara(camara) {
            c.flujo.devolver(indice);
        }
    }

    fn detener(&mut self, camara: u8) {
        if let Some(c) = self.camaras.get_mut(usize::from(camara)) {
            c.flujo.detener(self.aparato.as_mut());
        }
    }

    fn tomar_foto(&mut self, camara: u8, pedido: &Pedido) -> Result<(), Fallo> {
        let c = self.camaras.get_mut(usize::from(camara)).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "esa cámara no existe"))?;
        c.flujo.foto(self.aparato.as_mut(), &self.avisos, AVISO_FLUJO + u32::from(camara), pedido)
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        let id = paquete.datos[0];
        match numero {
            AVISO_ESTADO => self.atender_estado(id, &mut sucesos),
            AVISO_RETIRO => self.ausente = true,
            n => {
                if let Some(i) = n.checked_sub(AVISO_FLUJO)
                    && let Some(c) = self.camaras.get_mut(i as usize)
                {
                    c.flujo.atender(self.aparato.as_mut(), &self.avisos, n, id, &mut sucesos);
                }
            }
        }
        sucesos
    }

    fn proximo_plazo(&self) -> Option<i64> {
        self.camaras.iter().filter_map(|c| c.flujo.proximo_plazo()).min()
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        for c in &mut self.camaras {
            c.flujo.vencer(self.aparato.as_mut(), &mut sucesos);
        }
        sucesos
    }
}
