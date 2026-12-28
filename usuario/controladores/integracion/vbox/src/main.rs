//! La integración con VirtualBox: portapapeles, carpetas compartidas y
//! archivos arrastrados a su ventana, por las llamadas HGCM que presta
//! `ctl-buses-vbox`. El tamaño de la ventana lo atiende `ctl-video-vbox`. Los
//! datos, en I-084. Declaración:
//! `docs/declaraciones/ctl-integracion-vbox.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod arrastre;
mod carpetas;
mod hgcm;
mod portapapeles;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use controlador::buses::anfitrion::CanalAnfitrion;
use controlador::familias::integracion::{
    Carpeta, ControladorIntegracion, Integracion, MAX_CARPETAS, Sistema, Suceso, nombre_valido,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::remoto::anfitrion::Cliente;
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

use arrastre::Arrastre;
use carpetas::{Compartida, Servicio, SistemaShfl};
use hgcm::{Estado, Hgcm, P, Respuesta};
use portapapeles::Portapapeles;

const AVISO: u32 = 0;
/// `SHFL_FN_WAIT_FOR_MAPPINGS_CHANGES`.
const ESPERAR_CARPETAS: u32 = 22;

controlador::modulo! {
    nombre: "ctl-integracion-vbox",
    familia: Integracion,
    reglas: &[Regla::otro("anfitrion", "vbox-hgcm")],
    firmware: &[],
    iniciar: iniciar,
}

/// La pregunta por las carpetas que se agregan o se quitan, con su propio
/// cliente.
struct Vigia {
    cliente: u32,
    ficha: Option<u32>,
    version: u32,
}

struct Vbox {
    h: Hgcm,
    servicio: Arc<Servicio>,
    vigia: Option<Vigia>,
    portapapeles: Option<Portapapeles>,
    arrastre: Option<Arrastre>,
    carpetas: Vec<Compartida>,
    /// La época de HGCM con que se abrió todo.
    epoca: u32,
    con_sesion: bool,
    diario: Diario,
}

impl Vbox {
    /// Anota una respuesta del vigía; `true` si cambiaron las carpetas.
    fn vigia_dijo(vigia: &mut Vigia, r: &Respuesta) -> bool {
        let version = r.e32(0);
        let cambio = version != vigia.version;
        vigia.version = version;
        cambio
    }

    /// Deja pendiente la pregunta por las carpetas.
    fn esperar_carpetas(&mut self, sucesos: &mut Vec<Suceso>) {
        let Some(vigia) = &mut self.vigia else { return };
        for _ in 0..4 {
            match self.h.empezar(vigia.cliente, ESPERAR_CARPETAS, &[P::E32(vigia.version)]) {
                Ok(Estado::Pendiente(ficha)) => {
                    vigia.ficha = Some(ficha);
                    return;
                }
                Ok(Estado::Hecha(r)) if r.resultado >= 0 => {
                    if Self::vigia_dijo(vigia, &r) {
                        sucesos.push(Suceso::Carpetas);
                    }
                }
                // Los anfitriones viejos no avisan: la lista no se refresca.
                _ => break,
            }
        }
        self.vigia = None;
    }

    fn abrir_vigia(&mut self, sucesos: &mut Vec<Suceso>) {
        match self.h.conectar("VBoxSharedFolders") {
            Ok(cliente) => {
                self.vigia = Some(Vigia { cliente, ficha: None, version: 0 });
                self.esperar_carpetas(sucesos);
            }
            Err(f) => sucesos.push(Suceso::Aviso(format!("carpetas de VirtualBox: {}", f))),
        }
    }

    fn abrir_sesion(&mut self, sucesos: &mut Vec<Suceso>) {
        if self.portapapeles.is_none() {
            match Portapapeles::abrir(&self.h, sucesos) {
                Ok(p) => self.portapapeles = Some(p),
                Err(f) => sucesos.push(Suceso::Aviso(format!("portapapeles de VirtualBox: {}", f))),
            }
        }
        if self.arrastre.is_none() {
            match Arrastre::abrir(&self.h, sucesos) {
                Ok(a) => self.arrastre = Some(a),
                Err(f) => sucesos.push(Suceso::Aviso(format!("arrastrar de VirtualBox: {}", f))),
            }
        }
    }

    fn mirar(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        if let Err(f) = self.h.recibir() {
            sucesos.push(Suceso::Aviso(format!("VirtualBox: {}", f)));
            return sucesos;
        }
        let epoca = self.h.epoca();
        if epoca != self.epoca {
            // Se durmió o se restauró la máquina: se conecta todo otra vez.
            self.epoca = epoca;
            self.vigia = None;
            self.portapapeles = None;
            self.arrastre = None;
            self.abrir_vigia(&mut sucesos);
            if self.con_sesion {
                self.abrir_sesion(&mut sucesos);
            }
            sucesos.push(Suceso::Carpetas);
            return sucesos;
        }
        if let Some(p) = &mut self.portapapeles {
            p.atender(&self.h, &mut sucesos);
        }
        if let Some(a) = &mut self.arrastre {
            a.atender(&self.h, &mut sucesos);
        }
        if let Some(vigia) = &mut self.vigia
            && let Some(ficha) = vigia.ficha
            && let Some(r) = self.h.tomar(ficha)
        {
            vigia.ficha = None;
            match r {
                Ok(r) if r.resultado >= 0 => {
                    if Self::vigia_dijo(vigia, &r) {
                        sucesos.push(Suceso::Carpetas);
                    }
                    self.esperar_carpetas(&mut sucesos);
                }
                _ => self.vigia = None,
            }
        }
        sucesos
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorIntegracion>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mal = || Fallo::protocolo("el servicio del anfitrión no llegó con su canal");
    let AparatoModulo::Otro { conexion, .. } = aparato else { return Err(mal()) };
    let canal = conexion.downcast::<biblioteca::Canal>().map_err(|_| mal())?;
    let canal = Cliente::nuevo(*canal)?;
    if canal.tipo() != "vbox-hgcm" {
        return Err(mal());
    }
    let h = Hgcm::nuevo(canal, &avisos, AVISO)?;
    let servicio = Arc::new(Servicio::nuevo(h.clone()));
    let epoca = h.epoca();
    let mut vbox = Vbox {
        h,
        servicio,
        vigia: None,
        portapapeles: None,
        arrastre: None,
        carpetas: Vec::new(),
        epoca,
        con_sesion: false,
        diario: {
            diario.anotar(String::from("integración con VirtualBox"));
            diario
        },
    };
    let mut sucesos = Vec::new();
    vbox.abrir_vigia(&mut sucesos);
    for s in sucesos {
        if let Suceso::Aviso(a) = s {
            vbox.diario.anotar(a);
        }
    }
    Ok(Box::new(vbox))
}

impl Comun for Vbox {
    fn describir(&self) -> String {
        format!("integración con VirtualBox: {} carpetas compartidas", self.carpetas.len())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        // El controlador de buses cancela las llamadas y suelta los clientes.
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.h.olvidar_todo();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorIntegracion for Vbox {
    fn anfitrion(&self) -> String {
        String::from("VirtualBox")
    }

    fn atender(&mut self, _numero: u32) -> Vec<Suceso> {
        self.mirar()
    }

    fn cada_ms(&self) -> Option<u32> {
        Some(1000)
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        self.mirar()
    }

    fn sesion(&mut self, activa: bool) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        self.con_sesion = activa;
        if activa {
            self.abrir_sesion(&mut sucesos);
            return sucesos;
        }
        let portapapeles = self.portapapeles.take().map(|p| p.cerrar(&self.h));
        let arrastre = self.arrastre.take().map(|a| a.cerrar(&self.h, &mut sucesos));
        for r in [portapapeles, arrastre].into_iter().flatten() {
            if let Err(f) = r {
                sucesos.push(Suceso::Aviso(format!("VirtualBox: {}", f)));
            }
        }
        sucesos
    }

    fn copiar(&mut self, texto: &str) -> Result<(), Fallo> {
        match &mut self.portapapeles {
            Some(p) => p.copiar(&self.h, texto),
            None => Err(Fallo::ausente("el portapapeles de VirtualBox")),
        }
    }

    fn carpetas(&mut self) -> Result<Vec<Carpeta>, Fallo> {
        let mut todas = self.servicio.carpetas()?;
        todas.retain(|c| nombre_valido(&c.nombre));
        todas.truncate(MAX_CARPETAS);
        self.carpetas = todas;
        Ok(self.carpetas.iter().map(|c| Carpeta { nombre: c.nombre.clone(), solo_lectura: c.solo_lectura }).collect())
    }

    fn abrir_carpeta(&mut self, nombre: &str) -> Result<Sistema, Fallo> {
        let Some(c) = self.carpetas.iter().find(|c| c.nombre == nombre) else {
            return Err(Fallo::ausente("esa carpeta"));
        };
        Ok(Box::new(SistemaShfl::nuevo(Arc::clone(&self.servicio), nombre, c.solo_lectura)?))
    }
}
