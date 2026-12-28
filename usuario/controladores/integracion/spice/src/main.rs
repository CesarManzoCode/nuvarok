//! El agente de SPICE (anfitriones QEMU/KVM): portapapeles, tamaño de la
//! ventana y archivos arrastrados a ella, por el puerto
//! `com.redhat.spice.0` que ofrece `ctl-buses-virtio-console`. Los datos, en
//! I-084. Declaración: `docs/declaraciones/ctl-integracion-spice.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod protocolo;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::anfitrion::CanalAnfitrion;
use controlador::familias::integracion::{
    ControladorIntegracion, Integracion, MAX_TEXTO, Suceso, nombre_valido,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::remoto::anfitrion::Cliente;
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

use protocolo::{AL_CLIENTE, Entrada, Mensaje, armar};

const AVISO: u32 = 0;
/// La operación del canal.
const MANDAR: u32 = 1;

/// `VD_AGENT_*`.
const MONITORES: u32 = 2;
const RESPUESTA: u32 = 3;
const PORTAPAPELES: u32 = 4;
const CAPACIDADES: u32 = 6;
const TOMAR: u32 = 7;
const PEDIR: u32 = 8;
const ARCHIVO_EMPIEZA: u32 = 10;
const ARCHIVO_ESTADO: u32 = 11;
const ARCHIVO_DATOS: u32 = 12;
const CLIENTE_FUERA: u32 = 13;
/// `VD_AGENT_CAP_*`: monitores, respuesta, portapapeles a pedido, monitores
/// salteados, fin de línea LF y tamaño máximo del portapapeles.
const RASGOS: u32 = 1 << 1 | 1 << 2 | 1 << 5 | 1 << 7 | 1 << 8 | 1 << 10;
/// `VD_AGENT_CLIPBOARD_*`.
const NADA: u32 = 0;
const TEXTO: u32 = 1;
/// `VD_AGENT_SUCCESS`.
const BIEN: u32 = 1;
/// `VD_AGENT_FILE_XFER_STATUS_*`.
const PUEDE_MANDAR: u32 = 0;
const ERROR: u32 = 2;
const RECIBIDO: u32 = 3;
const MAX_ARCHIVOS: usize = 16;
const MAX_PANTALLAS: usize = 16;
const MAX_LADO: u32 = 16384;

controlador::modulo! {
    nombre: "ctl-integracion-spice",
    familia: Integracion,
    reglas: &[Regla::otro("anfitrion", "spice")],
    firmware: &[],
    iniciar: iniciar,
}

struct Agente {
    canal: Cliente,
    entrada: Entrada,
    /// El anfitrión ya sabe qué se entiende aquí.
    anunciado: bool,
    con_sesion: bool,
    /// Lo que se le ofrece cuando lo pida.
    texto: String,
    /// Cuánto falta de cada archivo que está llegando.
    archivos: BTreeMap<u32, u64>,
    diario: Diario,
}

fn u32_en(d: &[u8], en: usize) -> Option<u32> {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)
}

/// El valor de `clave` en el texto de `VD_AGENT_FILE_XFER_START`, que tiene la
/// forma de un archivo de claves de GLib.
fn valor<'a>(texto: &'a str, clave: &str) -> Option<&'a str> {
    texto.lines().find_map(|l| l.trim_start().strip_prefix(clave)?.trim_start().strip_prefix('='))
}

/// El nombre con sus escapes deshechos, como una sola componente.
fn nombre_de(escrito: &str) -> String {
    let mut n = String::new();
    let mut letras = escrito.chars();
    while let Some(c) = letras.next() {
        if c != '\\' {
            n.push(c);
            continue;
        }
        match letras.next() {
            Some('s') => n.push(' '),
            Some('\\') => n.push('\\'),
            // Saltos de línea y tabuladores no van en un nombre.
            _ => n.push('_'),
        }
    }
    let ultima = n.rsplit('/').next().unwrap_or_default();
    if nombre_valido(ultima) { String::from(ultima) } else { String::from("recibido") }
}

impl Agente {
    fn mandar(&mut self, puerto: u32, tipo: u32, datos: &[u8]) -> Result<(), Fallo> {
        self.canal.pedir(MANDAR, &armar(puerto, tipo, datos)).map(drop)
    }

    /// Manda y, si no se puede, lo cuenta.
    fn decir(&mut self, puerto: u32, tipo: u32, datos: &[u8], sucesos: &mut Vec<Suceso>) {
        if let Err(f) = self.mandar(puerto, tipo, datos) {
            sucesos.push(Suceso::Aviso(format!("SPICE: {}", f)));
        }
    }

    fn anunciar(&mut self, pide_respuesta: bool) -> Result<(), Fallo> {
        let mut d = u32::from(pide_respuesta).to_le_bytes().to_vec();
        d.extend_from_slice(&RASGOS.to_le_bytes());
        self.mandar(AL_CLIENTE, CAPACIDADES, &d)?;
        self.anunciado = true;
        Ok(())
    }

    fn estado_de_archivo(&mut self, id: u32, estado: u32, sucesos: &mut Vec<Suceso>) {
        let mut d = id.to_le_bytes().to_vec();
        d.extend_from_slice(&estado.to_le_bytes());
        self.decir(AL_CLIENTE, ARCHIVO_ESTADO, &d, sucesos);
    }

    fn abandonar(&mut self, sucesos: &mut Vec<Suceso>) {
        for (id, _) in core::mem::take(&mut self.archivos) {
            sucesos.push(Suceso::Termina { archivo: id, completo: false });
        }
    }

    fn mensaje(&mut self, m: Mensaje, sucesos: &mut Vec<Suceso>) {
        let d = m.datos.as_slice();
        match m.tipo {
            CAPACIDADES => {
                if u32_en(d, 0).is_some_and(|pide| pide != 0)
                    && let Err(f) = self.anunciar(false)
                {
                    sucesos.push(Suceso::Aviso(format!("SPICE: {}", f)));
                }
            }
            MONITORES => {
                let cuantos = u32_en(d, 0).unwrap_or(0) as usize;
                for i in 0..cuantos.min(MAX_PANTALLAS) {
                    // Cada monitor: alto, ancho, profundidad, x, y.
                    let (Some(alto), Some(ancho)) = (u32_en(d, 8 + 20 * i), u32_en(d, 12 + 20 * i)) else { break };
                    if (1..=MAX_LADO).contains(&ancho) && (1..=MAX_LADO).contains(&alto) {
                        sucesos.push(Suceso::Medida { pantalla: i as u32, ancho, alto });
                    }
                }
                let mut r = MONITORES.to_le_bytes().to_vec();
                r.extend_from_slice(&BIEN.to_le_bytes());
                self.decir(m.puerto, RESPUESTA, &r, sucesos);
            }
            TOMAR => {
                if d.chunks_exact(4).any(|t| u32_en(t, 0) == Some(TEXTO)) {
                    self.decir(AL_CLIENTE, PEDIR, &TEXTO.to_le_bytes(), sucesos);
                }
            }
            PEDIR => {
                let tipo = if u32_en(d, 0) == Some(TEXTO) { TEXTO } else { NADA };
                let mut r = tipo.to_le_bytes().to_vec();
                if tipo == TEXTO {
                    r.extend_from_slice(self.texto.as_bytes());
                }
                self.decir(AL_CLIENTE, PORTAPAPELES, &r, sucesos);
            }
            PORTAPAPELES => {
                if u32_en(d, 0) != Some(TEXTO) {
                    return;
                }
                let datos = d.get(4..).unwrap_or_default();
                let texto = String::from_utf8_lossy(datos).replace("\r\n", "\n");
                let texto = texto.trim_end_matches('\0');
                if !texto.is_empty() && texto.len() <= MAX_TEXTO && texto != self.texto {
                    self.texto = String::from(texto);
                    sucesos.push(Suceso::Texto(self.texto.clone()));
                }
            }
            ARCHIVO_EMPIEZA => {
                let Some(id) = u32_en(d, 0) else { return };
                let texto = d.get(4..).unwrap_or_default();
                let texto = texto.split(|&b| b == 0).next().unwrap_or_default();
                let texto = String::from_utf8_lossy(texto);
                let nombre = valor(&texto, "name").map(nombre_de);
                let tamano = valor(&texto, "size").and_then(|t| t.trim().parse::<u64>().ok());
                match (nombre, tamano) {
                    (Some(nombre), Some(tamano))
                        if self.con_sesion && self.archivos.len() < MAX_ARCHIVOS && !self.archivos.contains_key(&id) =>
                    {
                        sucesos.push(Suceso::Empieza { archivo: id, nombre, tamano });
                        self.estado_de_archivo(id, PUEDE_MANDAR, sucesos);
                        if tamano == 0 {
                            sucesos.push(Suceso::Termina { archivo: id, completo: true });
                            self.estado_de_archivo(id, RECIBIDO, sucesos);
                        } else {
                            self.archivos.insert(id, tamano);
                        }
                    }
                    _ => self.estado_de_archivo(id, ERROR, sucesos),
                }
            }
            ARCHIVO_DATOS => {
                // Número, largo (64 bits) y los bytes.
                let Some(id) = u32_en(d, 0) else { return };
                let largo = u64::from(u32_en(d, 4).unwrap_or(0)) | u64::from(u32_en(d, 8).unwrap_or(0)) << 32;
                let Some(&faltan) = self.archivos.get(&id) else { return };
                let datos = usize::try_from(largo).ok().and_then(|n| d.get(12..12usize.checked_add(n)?));
                match datos {
                    Some(datos) if largo <= faltan => {
                        sucesos.push(Suceso::Trozo { archivo: id, datos: datos.to_vec() });
                        if largo == faltan {
                            self.archivos.remove(&id);
                            sucesos.push(Suceso::Termina { archivo: id, completo: true });
                            self.estado_de_archivo(id, RECIBIDO, sucesos);
                        } else {
                            self.archivos.insert(id, faltan - largo);
                        }
                    }
                    _ => {
                        self.archivos.remove(&id);
                        sucesos.push(Suceso::Aviso(String::from("SPICE: llegó un trozo de archivo que no cuadra")));
                        sucesos.push(Suceso::Termina { archivo: id, completo: false });
                        self.estado_de_archivo(id, ERROR, sucesos);
                    }
                }
            }
            // El anfitrión cancela un envío.
            ARCHIVO_ESTADO => {
                if let Some(id) = u32_en(d, 0)
                    && self.archivos.remove(&id).is_some()
                {
                    sucesos.push(Suceso::Termina { archivo: id, completo: false });
                }
            }
            // Se cerró la ventana: quien vuelva se presenta de nuevo.
            CLIENTE_FUERA => self.abandonar(sucesos),
            _ => {}
        }
    }

    fn mirar(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        let mut mensajes = Vec::new();
        for _ in 0..64 {
            match self.canal.recoger() {
                Ok(Some(datos)) => {
                    if let Err(que) = self.entrada.sumar(&datos, &mut mensajes) {
                        sucesos.push(Suceso::Aviso(format!("SPICE: {}", que)));
                        self.abandonar(&mut sucesos);
                    }
                }
                Ok(None) => break,
                // El puerto puede no estar todavía tras despertar.
                Err(_) => break,
            }
            for m in mensajes.drain(..) {
                self.mensaje(m, &mut sucesos);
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
    let mut canal = Cliente::nuevo(*canal)?;
    if canal.tipo() != "spice" {
        return Err(mal());
    }
    canal.vigilar(&avisos, AVISO)?;
    diario.anotar(String::from("agente de SPICE"));
    let mut agente = Agente {
        canal,
        entrada: Entrada::default(),
        anunciado: false,
        con_sesion: false,
        texto: String::new(),
        archivos: BTreeMap::new(),
        diario,
    };
    // Si la ventana del anfitrión aún no está, se vuelve a intentar.
    if let Err(f) = agente.anunciar(true) {
        agente.diario.anotar(format!("SPICE todavía no atiende: {}", f));
    }
    Ok(Box::new(agente))
}

impl Comun for Agente {
    fn describir(&self) -> String {
        format!(
            "agente de SPICE: {}",
            if self.anunciado { "presentado al anfitrión" } else { "esperando a la ventana del anfitrión" }
        )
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
        self.entrada.vaciar();
        // El puerto puede tardar en volver: `vigilar` insiste.
        self.anunciado = false;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorIntegracion for Agente {
    fn anfitrion(&self) -> String {
        String::from("SPICE")
    }

    fn atender(&mut self, _numero: u32) -> Vec<Suceso> {
        self.mirar()
    }

    fn cada_ms(&self) -> Option<u32> {
        Some(2000)
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        if !self.anunciado {
            // Sin ventana del otro lado no hay a quién decírselo.
            let _ = self.anunciar(true);
        }
        self.mirar()
    }

    fn sesion(&mut self, activa: bool) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        self.con_sesion = activa;
        if !activa {
            let ids: Vec<u32> = self.archivos.keys().copied().collect();
            for id in ids {
                self.estado_de_archivo(id, ERROR, &mut sucesos);
            }
            self.abandonar(&mut sucesos);
        }
        sucesos
    }

    fn copiar(&mut self, texto: &str) -> Result<(), Fallo> {
        self.texto = String::from(texto);
        self.mandar(AL_CLIENTE, TOMAR, &TEXTO.to_le_bytes())
    }
}
