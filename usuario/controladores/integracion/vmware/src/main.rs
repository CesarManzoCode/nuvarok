//! La integración con VMware: portapapeles, carpetas compartidas (HGFS), el
//! tamaño de la ventana y los archivos arrastrados a ella, por la mensajería que presta `ctl-buses-vmware`. Los
//! datos, en I-084. Declaración:
//! `docs/declaraciones/ctl-integracion-vmware.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod arrastre;
mod hgfs;
mod hgfs_servidor;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use comun::archivos::TipoNodo;
use controlador::buses::anfitrion::CanalAnfitrion;
use controlador::familias::integracion::{
    Carpeta, ControladorIntegracion, Integracion, MAX_CARPETAS, MAX_TEXTO, Sistema, Suceso, nombre_valido,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::remoto::anfitrion::Cliente;
use controlador::{AparatoModulo, Causa, Contexto, Fallo, Regla};

use arrastre::Arrastre;
use hgfs::{Canal, SistemaHgfs};

const AVISO: u32 = 0;
/// Operaciones de la mensajería.
const PEDIR: u32 = 1;
const LEER_PORTAPAPELES: u32 = 2;
const ESCRIBIR_PORTAPAPELES: u32 = 3;
const RESPONDER: u32 = 4;
/// La versión de arrastrar y soltar que se habla.
const VERSION_ARRASTRE: &[u8] = b"tools.capability.dnd_version 4";
const PREGUNTA_VERSION: &[u8] = b"vmx.capability.dnd_version";
/// Que aquí hay un servidor HGFS.
const SERVIDOR: &[u8] = b"tools.capability.hgfs_server toolbox 1";
/// Lo que se anuncia para que la ventana pida su tamaño. La topología va antes
/// que la resolución (lo exige el anfitrión) y con 2, que es como la entiende.
const RASGOS: [&[u8]; 4] = [
    b"tools.capability.display_topology_set 2",
    b"tools.capability.display_global_offset 1",
    b"tools.capability.resolution_set 1",
    b"tools.capability.resolution_server toolbox 1",
];
/// Cada cuántas vueltas de `vigilar` se mira si cambiaron las carpetas.
const VUELTAS_CARPETAS: u32 = 10;
const MAX_LADO: u32 = 16384;
const MAX_PANTALLAS: usize = 16;

controlador::modulo! {
    nombre: "ctl-integracion-vmware",
    familia: Integracion,
    reglas: &[Regla::otro("anfitrion", "vmware")],
    firmware: &[],
    iniciar: iniciar,
}

struct Vmware {
    canal: Canal,
    carpetas: Vec<String>,
    con_sesion: bool,
    vueltas: u32,
    /// El último texto de un lado o del otro.
    texto: String,
    /// El último error contado, para no repetirlo en cada vuelta.
    fallando: bool,
    arrastre: Arrastre,
    diario: Diario,
}

/// `ancho alto` válidos.
fn medida(ancho: &str, alto: &str) -> Option<(u32, u32)> {
    let lado = |t: &str| t.parse::<u32>().ok().filter(|n| (1..=MAX_LADO).contains(n));
    Some((lado(ancho)?, lado(alto)?))
}

/// Lo que pide `Resolution_Set w h` o `DisplayTopology_Set n , x y w h , …`.
fn medidas(pedido: &str) -> Vec<Suceso> {
    let mut partes = pedido.trim_end_matches('\0').splitn(2, ' ');
    let (nombre, resto) = (partes.next().unwrap_or_default(), partes.next().unwrap_or_default());
    match nombre {
        "Resolution_Set" => {
            let mut p = resto.split_whitespace();
            let m = p.next().zip(p.next()).and_then(|(a, b)| medida(a, b));
            m.map(|(ancho, alto)| Suceso::Medida { pantalla: 0, ancho, alto }).into_iter().collect()
        }
        "DisplayTopology_Set" => resto
            .split(',')
            .skip(1)
            .take(MAX_PANTALLAS)
            .enumerate()
            .filter_map(|(i, pantalla)| {
                let mut p = pantalla.split_whitespace().skip(2);
                let (ancho, alto) = p.next().zip(p.next()).and_then(|(a, b)| medida(a, b))?;
                Some(Suceso::Medida { pantalla: i as u32, ancho, alto })
            })
            .collect(),
        _ => Vec::new(),
    }
}

impl Vmware {
    fn pedir(&self, operacion: u32, carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.canal.tomar().pedir(operacion, carga)
    }

    fn anunciar(&self, sucesos: &mut Vec<Suceso>) {
        for rasgo in RASGOS {
            match self.pedir(PEDIR, rasgo) {
                Ok(r) if r.starts_with(b"1 ") => {}
                // Algún producto puede no conocer alguno: se cuenta y se sigue.
                Ok(r) => sucesos.push(Suceso::Aviso(format!(
                    "VMware no aceptó «{}»: {}",
                    String::from_utf8_lossy(rasgo),
                    String::from_utf8_lossy(&r)
                ))),
                Err(f) => sucesos.push(Suceso::Aviso(format!("VMware: {}", f))),
            }
        }
        self.anunciar_arrastre(sucesos);
    }

    /// Lo de arrastrar archivos: que hay servidor HGFS, la versión, y el saludo
    /// si el anfitrión habla la 4.
    fn anunciar_arrastre(&self, sucesos: &mut Vec<Suceso>) {
        let pasos = self.pedir(PEDIR, SERVIDOR).and_then(|_| self.pedir(PEDIR, VERSION_ARRASTRE)).and_then(|_| {
            let r = self.pedir(PEDIR, PREGUNTA_VERSION)?;
            let version = r
                .strip_prefix(b"1 ")
                .and_then(|v| core::str::from_utf8(v).ok())
                .and_then(|v| v.trim_end_matches('\0').trim().parse::<u32>().ok());
            if version.is_some_and(|v| v >= 4) {
                self.transportar(&arrastre::saludo())?;
            }
            Ok(())
        });
        if let Err(f) = pasos {
            sucesos.push(Suceso::Aviso(format!("arrastrar archivos desde VMware: {}", f)));
        }
    }

    fn transportar(&self, paquete: &[u8]) -> Result<(), Fallo> {
        let mut mensaje = b"dnd.transport ".to_vec();
        mensaje.extend_from_slice(paquete);
        self.pedir(PEDIR, &mensaje).map(drop)
    }

    /// Lo que pide el anfitrión.
    fn pedido(&mut self, p: &[u8], sucesos: &mut Vec<Suceso>) {
        let corte = p.iter().position(|&b| b == b' ' || b == 0).unwrap_or(p.len());
        let (nombre, resto) = p.split_at(corte);
        let resto = resto.get(1..).unwrap_or_default();
        match nombre {
            b"Capabilities_Register" => self.anunciar(sucesos),
            b"f" => {
                let respuesta = self.arrastre.servidor.atender(resto, sucesos);
                if let Err(f) = self.pedir(RESPONDER, &respuesta) {
                    sucesos.push(Suceso::Aviso(format!("VMware: {}", f)));
                }
            }
            b"dnd.transport" => {
                for paquete in self.arrastre.paquete(resto, self.con_sesion, sucesos) {
                    if let Err(f) = self.transportar(&paquete) {
                        sucesos.push(Suceso::Aviso(format!("arrastrar archivos desde VMware: {}", f)));
                    }
                }
            }
            _ => sucesos.extend(medidas(&String::from_utf8_lossy(p))),
        }
    }

    fn listar(&self) -> Result<Vec<String>, Fallo> {
        let entradas = hgfs::listar(&self.canal, "")
            .map_err(|e| Fallo::nuevo(Causa::Protocolo, format!("carpetas compartidas de VMware: {}", e)))?;
        Ok(entradas
            .into_iter()
            .filter(|(n, t)| *t == TipoNodo::Directorio && nombre_valido(n))
            .map(|(n, _)| n)
            .take(MAX_CARPETAS)
            .collect())
    }

    fn mirar(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        for _ in 0..256 {
            let pedido = self.canal.tomar().recoger();
            match pedido {
                Ok(Some(p)) => self.pedido(&p, &mut sucesos),
                Ok(None) => break,
                Err(f) => {
                    sucesos.push(Suceso::Aviso(format!("VMware: {}", f)));
                    break;
                }
            }
        }
        sucesos
    }

    fn portapapeles(&mut self, sucesos: &mut Vec<Suceso>) {
        match self.pedir(LEER_PORTAPAPELES, &[]) {
            Ok(r) => {
                self.fallando = false;
                let Some((_, datos)) = r.split_first() else { return };
                let datos = datos.split(|&b| b == 0).next().unwrap_or_default();
                let texto = String::from_utf8_lossy(datos).replace("\r\n", "\n");
                if !texto.is_empty() && texto.len() <= MAX_TEXTO && texto != self.texto {
                    self.texto = texto.clone();
                    sucesos.push(Suceso::Texto(texto));
                }
            }
            Err(f) if !self.fallando => {
                self.fallando = true;
                sucesos.push(Suceso::Aviso(format!("portapapeles de VMware: {}", f)));
            }
            Err(_) => {}
        }
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorIntegracion>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mal = || Fallo::protocolo("el servicio del anfitrión no llegó con su canal");
    let AparatoModulo::Otro { conexion, .. } = aparato else { return Err(mal()) };
    let canal = conexion.downcast::<biblioteca::Canal>().map_err(|_| mal())?;
    let mut canal = Cliente::nuevo(*canal)?;
    if canal.tipo() != "vmware" {
        return Err(mal());
    }
    canal.vigilar(&avisos, AVISO)?;
    diario.anotar(String::from("integración con VMware"));
    let mut vmware = Vmware {
        canal: Arc::new(Mutex::new(canal)),
        carpetas: Vec::new(),
        con_sesion: false,
        vueltas: 0,
        texto: String::new(),
        fallando: false,
        arrastre: Arrastre::default(),
        diario,
    };
    let mut sucesos = Vec::new();
    vmware.anunciar(&mut sucesos);
    for s in sucesos {
        if let Suceso::Aviso(a) = s {
            vmware.diario.anotar(a);
        }
    }
    Ok(Box::new(vmware))
}

impl Comun for Vmware {
    fn describir(&self) -> String {
        format!("integración con VMware: {} carpetas compartidas", self.carpetas.len())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut sucesos = Vec::new();
        self.anunciar(&mut sucesos);
        let notas = sucesos.into_iter().filter_map(|s| if let Suceso::Aviso(a) = s { Some(a) } else { None }).collect();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorIntegracion for Vmware {
    fn anfitrion(&self) -> String {
        String::from("VMware")
    }

    fn atender(&mut self, _numero: u32) -> Vec<Suceso> {
        self.mirar()
    }

    fn cada_ms(&self) -> Option<u32> {
        Some(1000)
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        let mut sucesos = self.mirar();
        if self.con_sesion {
            self.portapapeles(&mut sucesos);
        }
        self.vueltas = self.vueltas.wrapping_add(1);
        if self.vueltas % VUELTAS_CARPETAS == 0
            && let Ok(ahora) = self.listar()
            && ahora != self.carpetas
        {
            sucesos.push(Suceso::Carpetas);
        }
        sucesos
    }

    fn sesion(&mut self, activa: bool) -> Vec<Suceso> {
        self.con_sesion = activa;
        let mut sucesos = Vec::new();
        if !activa {
            self.arrastre.abandonar(&mut sucesos);
        }
        sucesos
    }

    fn copiar(&mut self, texto: &str) -> Result<(), Fallo> {
        self.texto = String::from(texto);
        self.pedir(ESCRIBIR_PORTAPAPELES, texto.as_bytes()).map(drop)
    }

    fn carpetas(&mut self) -> Result<Vec<Carpeta>, Fallo> {
        self.carpetas = self.listar()?;
        Ok(self.carpetas.iter().map(|n| Carpeta { nombre: n.clone(), solo_lectura: false }).collect())
    }

    fn abrir_carpeta(&mut self, nombre: &str) -> Result<Sistema, Fallo> {
        if !self.carpetas.iter().any(|c| c == nombre) {
            return Err(Fallo::ausente("esa carpeta"));
        }
        Ok(Box::new(SistemaHgfs::nuevo(Arc::clone(&self.canal), nombre)))
    }
}
