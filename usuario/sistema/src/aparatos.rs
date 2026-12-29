//! Los aparatos de la máquina como datos, para `sistema::orden::APARATOS`. Se
//! pregunta en un hilo aparte: un aparato que tarda no detiene la sesión.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use archivos::discos::{Disco as DiscoVisto, Discos};
use biblioteca as nv;
use controlador::familias::almacenamiento::Transporte;
use controlador::familias::plataforma::{Clase, Lectura, Magnitud};
use entorno::aparatos::{Aparatos, Disco, Edid, Maquina, Particion, Sensor, Usb, es, magnitud, que, transporte};
use entorno::codec::Escritor;
use entorno::llamar::MAX_RESPUESTA;
use comun::bloques::AparatoBloques;
use nv::interfaz::TipoRecurso;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante, plazo_en};
use nv::{Canal, Recurso, println};
use video::protocolo::varias::es as es_pantalla;

use crate::base::Base;
use crate::plataforma_teclas::Compartido;

/// Cuánto vale la tabla de particiones leída de un disco.
const VALE_TABLA: Duracion = Duracion::desde_s(60);
/// Preguntas a la vez como mucho.
const MAXIMO_A_LA_VEZ: usize = 8;

/// Las conexiones propias de estas preguntas. La que falte no aporta nada.
struct Fuentes {
    discos: Discos,
    usb: Option<usb::Cliente>,
    video: Option<video::cliente::Cliente>,
    plataforma: Compartido,
    acpi: Option<Recurso>,
    /// Las tablas ya leídas y cuándo.
    tablas: Vec<(DiscoVisto, Instante, Vec<Particion>)>,
}

pub struct Preguntas(Arc<Mutex<Fuentes>>);

fn error(que: &str, e: nv::Error) -> String {
    format!("{}: {} ({:?})", que, e.nombre(), e)
}

/// Lo que dio, o nada y el fallo dicho.
fn o_fallo<T>(r: Result<T, String>, fallos: &mut Vec<String>) -> Option<T> {
    r.map_err(|t| fallos.push(t)).ok()
}

impl Preguntas {
    pub fn nuevas(base: &Base, plataforma: Compartido) -> Preguntas {
        let mut fallos = Vec::new();
        let mut otra_usb =
            || o_fallo(base.usb.as_ref()?.conectar().map_err(|e| error("otra conexión con usb", e)), &mut fallos);
        let (usb, almacenes) = (otra_usb(), otra_usb());
        let internos = base
            .disco
            .as_ref()
            .and_then(|c| o_fallo(c.conectar(true).map_err(|e| error("otra conexión con disco", e)), &mut fallos));
        let video = base
            .video
            .as_ref()
            .and_then(|c| o_fallo(c.conectar().map_err(|e| format!("otra conexión con video: {}", e.texto)), &mut fallos));
        let acpi = base
            .raiz
            .as_ref()
            .and_then(|r| o_fallo(r.derivar(TipoRecurso::Acpi).map_err(|e| error("el recurso Acpi", e)), &mut fallos));
        for f in fallos {
            println!("sistema: aparatos de la máquina: {}", f);
        }
        let discos = Discos { usb: almacenes, internos, armados: None };
        Preguntas(Arc::new(Mutex::new(Fuentes { discos, usb, video, plataforma, acpi, tablas: Vec::new() })))
    }

    /// Un canal por el que llegará, en un mensaje, lo que se pide (`que::*`).
    pub fn preguntar(&self, pedido: u32) -> Result<Canal, String> {
        // Cada pregunta en curso tiene su copia.
        if Arc::strong_count(&self.0) > MAXIMO_A_LA_VEZ {
            return Err(String::from("hay demasiadas preguntas por los aparatos sin contestar"));
        }
        let (nuestro, suyo) = crate::base::par()?;
        let fuentes = self.0.clone();
        nv::hilo::lanzar("aparatos", move || {
            let a = fuentes.tomar().juntar(pedido);
            let mut e = Escritor::default();
            a.escribir(&mut e);
            // Si quien preguntó ya no espera, no hay a quién decirle.
            let _ = nuestro.escribir_esperando(&e.0, plazo_en(Duracion::desde_s(5)));
            0i64
        })
        .map_err(|e| error("crear el hilo de los aparatos", e))?;
        Ok(suyo)
    }
}

impl Fuentes {
    fn juntar(&mut self, pedido: u32) -> Aparatos {
        let mut a = Aparatos::default();
        let pide = |bit: u32| pedido & bit != 0;
        if pide(que::DISCOS) {
            self.discos(&mut a);
        }
        if pide(que::MAQUINA) {
            self.maquina(&mut a);
        }
        if pide(que::SENSORES) {
            self.sensores(&mut a);
        }
        if pide(que::PANTALLAS) {
            self.pantallas(&mut a);
        }
        if pide(que::USB) {
            self.usb(&mut a);
        }
        a
    }

    fn particiones(&mut self, d: &DiscoVisto, fallos: &mut Vec<String>) -> Vec<Particion> {
        if let Some((_, _, p)) = self.tablas.iter().find(|t| t.0 == *d && t.1.transcurrido() < VALE_TABLA) {
            return p.clone();
        }
        let tamano = d.tamano_bloque;
        let mut entero = self.discos.bloques(d, 0, d.bloques, true);
        let tabla = disco::gpt::leer_tabla(tamano, d.bloques, &mut |lba, n| {
            let mut v = vec![0u8; n as usize * tamano as usize];
            entero.leer(lba, &mut v).map(|()| v).map_err(|e| format!("leer la GPT de «{}», bloque {}: {:?}", d.nombre, lba, e))
        });
        let lista: Vec<Particion> = o_fallo(tabla, fallos)
            .map(|t| {
                t.particiones
                    .iter()
                    .map(|p| Particion {
                        numero: p.indice + 1,
                        primero: p.primer_lba,
                        sectores: p.sectores(),
                        tipo: p.tipo,
                        unica: p.unica,
                        nombre: String::from(p.nombre()),
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.tablas.retain(|t| t.0 != *d && t.1.transcurrido() < VALE_TABLA);
        self.tablas.push((d.clone(), Instante::ahora(), lista.clone()));
        lista
    }

    fn discos(&mut self, a: &mut Aparatos) {
        let mut lista = self.discos.listar();
        a.fallos.append(&mut lista.fallos);
        match self.discos.opticas() {
            Ok(o) => lista.discos.extend(o),
            Err(e) => a.fallos.push(error("las unidades ópticas", e)),
        }
        let infos = self.discos.internos.as_ref().and_then(|c| c.listar().ok()).unwrap_or_default();
        let almacenes = self.discos.usb.as_ref().and_then(|c| c.almacenes().ok()).unwrap_or_default();
        for d in &lista.discos {
            let origen = d.origen.numeros();
            let mut n = Disco {
                origen,
                sectores: d.bloques,
                tamano_sector: d.tamano_bloque,
                tamano_fisico: d.tamano_bloque,
                modelo: d.nombre.clone(),
                ..Disco::default()
            };
            match d.origen {
                archivos::discos::Origen::Usb(id) => {
                    n.transporte = transporte::USB;
                    if let Some(i) = almacenes.iter().find(|i| i.id == id) {
                        n.fabricante = String::from(i.vendedor().trim());
                        n.modelo = String::from(i.modelo().trim());
                        n.firmware = String::from(i.revision().trim());
                    }
                }
                archivos::discos::Origen::Interno(k) | archivos::discos::Origen::Armado(k) => {
                    if let Some(i) = infos.iter().find(|i| i.indice == k) {
                        interno(&mut n, i);
                    }
                    if let Some(Ok(u)) = self.discos.internos.as_ref().map(|c| c.detalle(k)) {
                        n.transporte = transporte_de(u.transporte);
                        n.fabricante = String::from(u.fabricante.trim());
                        n.identificador = u.identificador;
                    }
                }
            }
            // Un disco óptico no lleva tabla de particiones.
            if n.es & es::OPTICO == 0 {
                n.particiones = self.particiones(d, &mut a.fallos);
            }
            a.discos.push(n);
        }
    }

    fn usb(&self, a: &mut Aparatos) {
        let Some(c) = &self.usb else { return };
        let Some((lista, _)) = o_fallo(c.listar().map_err(|e| error("usb no dio sus aparatos", e)), &mut a.fallos) else { return };
        // Lo que ya ocupa lo demás de la respuesta.
        let mut medida = Escritor::default();
        a.escribir(&mut medida);
        for u in &lista {
            let suyos = if u.es_controlador() { None } else { c.descriptores(u.id).ok() }.unwrap_or_default();
            let mut n = Usb {
                id: u.id,
                padre: (u.padre != usb::SIN_PADRE).then_some(u.padre),
                controlador: u32::from(u.controlador),
                aparato: String::from(u.aparato()),
                ranura: u32::from(u.ranura),
                puerto: u32::from(u.puerto),
                puertos: u32::from(u.puertos),
                velocidad: match u.velocidad {
                    usb::velocidad::PLENA => 12,
                    usb::velocidad::BAJA => 1,
                    usb::velocidad::ALTA => 480,
                    usb::velocidad::SUPER => 5000,
                    usb::velocidad::SUPER_PLUS => 10000,
                    _ => 0,
                },
                bajo: u.velocidad == usb::velocidad::BAJA,
                version: u32::from(u.bcd_usb),
                fabricante: String::from(u.fabricante_texto()),
                producto: String::from(u.producto_texto()),
                serie: suyos.serie,
                descriptores: suyos.bytes,
                configuracion: u32::from(suyos.configuracion),
            };
            let antes = medida.0.len();
            n.escribir(&mut medida);
            if medida.0.len() > MAX_RESPUESTA - 2048 {
                // No caben todos en un mensaje: este va sin ellos.
                medida.0.truncate(antes);
                n.descriptores = Vec::new();
                n.escribir(&mut medida);
                a.fallos.push(format!("los descriptores del aparato USB {:#x} no cupieron en la respuesta", u.id));
            }
            a.usb.push(n);
        }
    }

    fn pantallas(&self, a: &mut Aparatos) {
        let Some(v) = &self.video else { return };
        match crate::monitores::equipo(v) {
            Ok(e) => a.pantallas = e,
            Err(f) => return a.fallos.push(format!("video no dio las pantallas: {}", f)),
        }
        let graficas = v.graficas().unwrap_or_default();
        for p in v.pantallas().unwrap_or_default().iter().filter(|p| p.es(es_pantalla::CONECTADA)) {
            let Some(g) = graficas.iter().find(|g| g.id == p.grafica) else { continue };
            // Una pantalla sin EDID se queda sin él.
            if let Ok(datos) = v.edid_de(p.grafica, p.conector) {
                a.edid.push(Edid { aparato: String::from(g.aparato()), monitor: String::from(p.nombre()), datos });
            }
        }
    }

    fn maquina(&self, a: &mut Aparatos) {
        let Some(r) = &self.acpi else { return };
        let Some(tabla) = o_fallo(r.smbios().map_err(|e| error("los datos del equipo (SMBIOS)", e)), &mut a.fallos) else { return };
        let q = controlador::smbios::leer(&tabla);
        a.maquina = Maquina {
            bios: [q.fabricante_bios, q.version_bios, q.fecha_bios],
            sistema: [q.fabricante, q.producto, q.version, q.familia, q.referencia],
            placa: [q.placa_fabricante, q.placa, q.placa_version],
            gabinete: [q.gabinete_fabricante, q.gabinete_version],
            clase_gabinete: u32::from(q.gabinete_clase),
        };
    }

    fn sensores(&self, a: &mut Aparatos) {
        // Vacía mientras `buses` no contesta.
        let Some(equipo) = self.plataforma.tomar().clone() else { return };
        let partes = equipo.plataforma.listar().map_err(|f| format!("plataforma no dio sus partes: {}", f));
        for p in o_fallo(partes, &mut a.fallos).unwrap_or_default() {
            if !matches!(p.clase, Clase::Sensor | Clase::Ventilador | Clase::Zona) {
                continue;
            }
            let leido = equipo.plataforma.leer(p.id).map_err(|f| format!("leer «{}»: {}", p.nombre, f));
            let Some(lectura) = o_fallo(leido, &mut a.fallos) else { continue };
            let mut n = Sensor { aparato: p.aparato, nombre: p.nombre, ..Sensor::default() };
            match lectura {
                Lectura::Sensor(s) => {
                    n.magnitud = match s.magnitud {
                        Magnitud::Temperatura => magnitud::TEMPERATURA,
                        Magnitud::Tension => magnitud::TENSION,
                        Magnitud::Corriente => magnitud::CORRIENTE,
                        Magnitud::Potencia => magnitud::POTENCIA,
                        Magnitud::Giro => magnitud::GIRO,
                        _ => continue,
                    };
                    (n.valor, n.minimo, n.maximo, n.critico) = (s.valor, s.minimo, s.maximo, s.critico);
                }
                Lectura::Ventilador(v) => {
                    n.magnitud = magnitud::GIRO;
                    n.valor = v.rpm.map(i64::from);
                }
                Lectura::Zona(z) => {
                    n.magnitud = magnitud::TEMPERATURA;
                    n.valor = z.temperatura_mc.map(i64::from);
                    n.critico = z.critica_mc.map(i64::from);
                }
                _ => continue,
            }
            a.sensores.push(n);
        }
    }
}

fn transporte_de(t: Transporte) -> u32 {
    match t {
        Transporte::Sata | Transporte::Ide => transporte::SATA,
        Transporte::Sas | Transporte::Scsi | Transporte::Ufs | Transporte::Raid => transporte::SCSI,
        Transporte::Nvme => transporte::NVME,
        Transporte::Usb => transporte::USB,
        Transporte::Sd | Transporte::Mmc => transporte::TARJETA,
        Transporte::Virtual => transporte::VIRTUAL,
        _ => transporte::OTRO,
    }
}

/// Lo que `disco` cuenta de uno suyo.
fn interno(n: &mut Disco, i: &disco::InfoDisco) {
    n.controlador = Some(i.controlador);
    n.tamano_fisico = i.tamano_fisico.max(i.tamano_sector);
    n.modelo = String::from(i.modelo().trim());
    n.serie = String::from(i.serie().trim());
    n.firmware = String::from(i.firmware().trim());
    n.movidos = Some((i.sectores_leidos, i.sectores_escritos));
    // Una rotación de 0 es que no lo dice: solo gira el que da sus vueltas.
    if i.rotacion > 1 && !i.tiene(disco::bandera::NO_ROTATORIO) {
        n.es |= es::ROTATORIO;
    }
    if i.tiene(disco::bandera::SOLO_LECTURA) {
        n.es |= es::SOLO_LECTURA;
    }
    if i.tipo == disco::tipo_disco::ATAPI {
        n.es |= es::OPTICO | es::SOLO_LECTURA;
    }
}
