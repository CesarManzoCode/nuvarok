//! Las órdenes de administración de MPI 3.0: hechos del firmware, sucesos,
//! colas, puerto, páginas de configuración, los destinos que hay (discos SAS y
//! SATA, NVMe y volúmenes) y las tareas SCSI. Los expansores los recorre el
//! firmware.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{Lugar, Transporte, estado};
use controlador::{Causa, Fallo};
use lsi::memoria::{le16, le32, le64, poner, poner16, poner32, poner64};
use lsi::{Clase, Destino, Gestion, PLAZO_GESTION_US, mpi};

use crate::chip::{CONFIGURACION, Datos, ETIQUETA_ACUSE, ETIQUETA_SUCESOS, FUNCION_SUCESOS, MAX_BYTES_NVME, Mpi3, TRAMA_ADMIN};

pub const PLAZO_US: u64 = 60_000_000;
/// Incluye el descubrimiento de los discos.
const PLAZO_PUERTO_US: u64 = 300_000_000;

const FUNCION_HECHOS: u8 = 0x01;
const FUNCION_PUERTO: u8 = 0x03;
const FUNCION_ACUSE: u8 = 0x05;
const FUNCION_UNIDAD: u8 = 0x08;
const FUNCION_CONFIG: u8 = 0x10;
const FUNCION_TAREA: u8 = 0x21;
const FUNCION_CREAR_PETICIONES: u8 = 0x70;
const FUNCION_CREAR_RESPUESTAS: u8 = 0x72;

/// Elemento simple, del equipo, que cierra la lista.
const ELEMENTO_UNICO: u32 = 0x08 << 24;

const PAGINA_APARATO: u8 = 0x12;
const LEER_CABECERA: u8 = 0x00;
const LEER_ACTUAL: u8 = 0x02;
const PAGINA_NO_VALIDA: u16 = 0x0022;
const ASA_SIGUIENTE: u32 = 0x0000_0000;

const FORMA_SAS: u8 = 0x00;
const FORMA_PCIE: u8 = 0x01;
const FORMA_VOLUMEN: u8 = 0x02;
const APARATO_PRESENTE: u16 = 0x0001;
const APARATO_OCULTO: u16 = 0x0008;
const APARATO_CONTROLADORA: u16 = 0x0080;
const SAS_DESTINO_SSP: u16 = 0x0100;
const SAS_DESTINO_STP: u16 = 0x0080;
const SAS_TIPO: u16 = 0x0007;
const SAS_APARATO_FINAL: u16 = 1;
const PCIE_TIPO: u16 = 0x0007;
const PCIE_NVME: u16 = 1;

const SUCESO_ESTADO_APARATO: u8 = 0x0d;
const SUCESO_TOPOLOGIA_SAS: u8 = 0x16;
const SUCESO_TOPOLOGIA_PCIE: u8 = 0x20;
/// Sucesos que piden volver a mirar los discos: aparato añadido, cambiado o
/// de estado, y las dos topologías.
const SUCESOS_DE_CAMBIO: [u8; 5] = [0x07, 0x08, SUCESO_ESTADO_APARATO, SUCESO_TOPOLOGIA_SAS, SUCESO_TOPOLOGIA_PCIE];
/// Los demás que interesan para el diario: los descubrimientos.
const SUCESOS_DE_AVISO: [u8; 2] = [0x11, 0x22];

const NO_RESPONDE: u8 = 0x02;
const RESPONDE: u8 = 0x06;
const ESTADO_OCULTADO: u8 = 0x02;
const ESTADO_VOLUMEN_IDO: u8 = 0x50;

const QUITAR_APARATO: u8 = 0x10;
const ACUSAR_OCULTO: u8 = 0x12;

const TAREA_ABORTAR: u8 = 0x01;
const TAREA_REINICIAR_DESTINO: u8 = 0x03;
const TAREA_REINICIAR_LUN: u8 = 0x05;

/// El IOCStatus de una respuesta de administración.
pub fn comprobar(que: &str, r: &[u8]) -> Result<(), Fallo> {
    let ioc = le16(r, 0x0a) & 0x7fff;
    if ioc != mpi::IOC_BIEN {
        return Err(Fallo::protocolo(format!("{}: IOCStatus {:#06x}, LogInfo {:#010x}", que, ioc, le32(r, 0x0c))));
    }
    Ok(())
}

pub fn hechos(s: &mut Mpi3) -> Result<Datos, Fallo> {
    const BYTES: usize = 0x70;
    let mut p = [0u8; 0x20];
    p[3] = FUNCION_HECHOS;
    s.pagina.poner_cero(0, BYTES);
    poner64(&mut p, 0x10, s.pagina.bus());
    poner32(&mut p, 0x18, BYTES as u32);
    poner32(&mut p, 0x1c, ELEMENTO_UNICO);
    let r = s.administrar(&mut p, PLAZO_US)?;
    comprobar("IOC FACTS", &r)?;
    controlador::pci::dma::recoger();
    let mut h = [0u8; BYTES];
    s.pagina.copiar_de(0, &mut h);
    // Los tamaños de entrada de las colas de operación están en la
    // configuración, como exponentes de 2.
    let c = s.regs.leer32(CONFIGURACION);
    let mut firmware = [0u8; 8];
    firmware.copy_from_slice(&h[0x08..0x10]);
    let d = Datos {
        producto: le16(&h, 0x1a),
        firmware,
        ordenes: le16(&h, 0x18),
        trama_respuesta: usize::from(le16(&h, 0x1e)) * 4,
        trama_peticion: 1usize << ((c >> 16) & 0x0f),
        descriptor_operacion: 1usize << ((c >> 20) & 0x0f),
        bytes_orden: u64::from(le16(&h, 0x2a)) * 4096,
        plazo_apagado: le16(&h, 0x4c),
    };
    if d.trama_peticion < TRAMA_ADMIN
        || d.trama_peticion > 4096
        || d.descriptor_operacion < 16
        || d.descriptor_operacion > 128
        || d.trama_respuesta < 0x38
        || d.trama_respuesta > 1024
    {
        return Err(Fallo::protocolo(format!(
            "IOC FACTS da entradas de {} y {} bytes y tramas de respuesta de {}",
            d.trama_peticion, d.descriptor_operacion, d.trama_respuesta
        )));
    }
    Ok(d)
}

/// Pide los sucesos; el firmware los manda como tramas de respuesta.
pub fn pedir_sucesos(s: &mut Mpi3) -> Result<(), Fallo> {
    let mut mascaras = [u32::MAX; 4];
    for &suceso in SUCESOS_DE_CAMBIO.iter().chain(&SUCESOS_DE_AVISO) {
        // Un bit puesto tapa el suceso.
        if let Some(m) = mascaras.get_mut(usize::from(suceso / 32)) {
            *m &= !(1 << (suceso % 32));
        }
    }
    let mut p = [0u8; 0x20];
    p[3] = FUNCION_SUCESOS;
    for (i, m) in mascaras.iter().enumerate() {
        poner32(&mut p, 0x10 + i * 4, *m);
    }
    let r = s.administrar_con(&mut p, ETIQUETA_SUCESOS, PLAZO_US)?;
    comprobar("EVENT NOTIFICATION", &r)
}

/// El par de colas de operación número 1, atendido por el vector 0.
pub fn crear_colas(s: &mut Mpi3, respuestas: u64, n_respuestas: u16, peticiones: u64, n_peticiones: u16) -> Result<(), Fallo> {
    let mut p = [0u8; 0x20];
    p[3] = FUNCION_CREAR_RESPUESTAS;
    p[0x0a] = 0x01; // con interrupción
    poner16(&mut p, 0x0c, n_respuestas);
    poner16(&mut p, 0x0e, 1);
    poner64(&mut p, 0x18, respuestas);
    let r = s.administrar(&mut p, PLAZO_US)?;
    comprobar("CREATE REPLY QUEUE", &r)?;
    let mut p = [0u8; 0x20];
    p[3] = FUNCION_CREAR_PETICIONES;
    poner16(&mut p, 0x0c, n_peticiones);
    poner16(&mut p, 0x0e, 1);
    poner16(&mut p, 0x10, 1);
    poner64(&mut p, 0x18, peticiones);
    let r = s.administrar(&mut p, PLAZO_US)?;
    comprobar("CREATE REQUEST QUEUE", &r)
}

pub fn encender_puerto(s: &mut Mpi3) -> Result<(), Fallo> {
    let mut p = [0u8; 0x0c];
    p[3] = FUNCION_PUERTO;
    let r = s.administrar(&mut p, PLAZO_PUERTO_US).map_err(|f| f.en("PORT ENABLE"))?;
    comprobar("PORT ENABLE", &r)
}

fn dar_por_ida(s: &mut Mpi3, asa: u16) {
    if asa != 0 && !s.idas.contains(&asa) && s.idas.len() < 4096 {
        s.idas.push(asa);
    }
}

pub fn suceso(s: &mut Mpi3, t: &[u8]) {
    let codigo = t.get(0x11).copied().unwrap_or(0);
    if !SUCESOS_DE_CAMBIO.contains(&codigo) && !SUCESOS_DE_AVISO.contains(&codigo) {
        return;
    }
    // Lo que de la trama son datos del suceso.
    let largo = usize::from(t.get(0x10).copied().unwrap_or(0)) * 4;
    let datos = t.get(0x18..).map_or(&[][..], |d| &d[..d.len().min(largo)]);
    s.diario.anotar(format!("suceso {:#04x}: {:#010x} {:#010x}", codigo, le32(datos, 0), le32(datos, 4)));
    match codigo {
        SUCESO_TOPOLOGIA_SAS | SUCESO_TOPOLOGIA_PCIE => {
            // SAS: entradas de 4 bytes desde 0x0c, con el motivo en los bits
            // bajos del estado del fy. PCIe: de 8 bytes desde 0x10.
            let (desde, paso, estado_en, mascara) =
                if codigo == SUCESO_TOPOLOGIA_SAS { (0x0c, 4, 3, 0x0f) } else { (0x10, 8, 2, 0xff) };
            let entradas = usize::from(datos.get(0x08).copied().unwrap_or(0));
            for i in 0..entradas {
                let d = desde + i * paso;
                let Some(e) = datos.get(d..d + paso) else { break };
                let asa = le16(e, 0);
                match e[estado_en] & mascara {
                    NO_RESPONDE => dar_por_ida(s, asa),
                    RESPONDE => s.idas.retain(|&a| a != asa),
                    _ => {}
                }
            }
        }
        SUCESO_ESTADO_APARATO => {
            let asa = le16(datos, 0x06);
            match datos.get(0x02).copied().unwrap_or(0) {
                ESTADO_VOLUMEN_IDO => dar_por_ida(s, asa),
                ESTADO_OCULTADO => {
                    // Se acusa aquí mismo: no hace falta esperar la respuesta.
                    let p = unidad(ETIQUETA_ACUSE, ACUSAR_OCULTO, asa);
                    if let Err(f) = s.entregar_admin(&p) {
                        s.diario.avisar(format!("{}", f));
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
    if SUCESOS_DE_CAMBIO.contains(&codigo) {
        s.cambio = true;
    }
    if t.get(0x07).is_some_and(|&m| m & 0x01 != 0) && s.acuses.len() < 32 {
        s.acuses.push((codigo, le32(t, 0x14)));
    }
}

pub fn acuse(suceso: u8, contexto: u32) -> [u8; 0x14] {
    let mut p = [0u8; 0x14];
    poner16(&mut p, 0x00, ETIQUETA_ACUSE);
    p[3] = FUNCION_ACUSE;
    p[0x0c] = suceso;
    poner32(&mut p, 0x10, contexto);
    p
}

/// IO UNIT CONTROL sobre un asa.
fn unidad(etiqueta: u16, operacion: u8, asa: u16) -> [u8; 0x40] {
    let mut p = [0u8; 0x40];
    poner16(&mut p, 0x00, etiqueta);
    p[3] = FUNCION_UNIDAD;
    p[0x0b] = operacion;
    poner16(&mut p, 0x30, asa);
    p
}

/// Una página de aparato; `None` cuando no hay más.
fn pagina_aparato(s: &mut Mpi3, direccion: u32) -> Result<Option<Vec<u8>>, Fallo> {
    let mut p = [0u8; 0x30];
    p[3] = FUNCION_CONFIG;
    p[0x0e] = PAGINA_APARATO;
    p[0x0f] = LEER_CABECERA;
    poner32(&mut p, 0x10, direccion);
    s.pagina.poner_cero(0, 8);
    poner64(&mut p, 0x20, s.pagina.bus());
    poner32(&mut p, 0x28, 8);
    poner32(&mut p, 0x2c, ELEMENTO_UNICO);
    let r = s.administrar(&mut p, PLAZO_GESTION_US)?;
    if le16(&r, 0x0a) & 0x7fff == PAGINA_NO_VALIDA {
        return Ok(None);
    }
    comprobar("CONFIG (cabecera de aparato)", &r)?;
    controlador::pci::dma::recoger();
    let mut cabecera = [0u8; 8];
    s.pagina.copiar_de(0, &mut cabecera);
    let dwords = le16(&cabecera, 0x04);
    let bytes = usize::from(dwords) * 4;
    if bytes < 0x38 || bytes > s.pagina.largo() {
        return Err(Fallo::protocolo(format!("la página de aparato dice medir {} bytes", bytes)));
    }
    p[0x0c] = cabecera[0];
    p[0x0f] = LEER_ACTUAL;
    poner16(&mut p, 0x14, dwords);
    s.pagina.poner_cero(0, bytes);
    poner32(&mut p, 0x28, bytes as u32);
    let r = s.administrar(&mut p, PLAZO_GESTION_US)?;
    if le16(&r, 0x0a) & 0x7fff == PAGINA_NO_VALIDA {
        return Ok(None);
    }
    comprobar("CONFIG (aparato)", &r)?;
    controlador::pci::dma::recoger();
    let mut b = alloc::vec![0u8; bytes];
    s.pagina.copiar_de(0, &mut b);
    Ok(Some(b))
}

/// El destino que describe una página de aparato, si es algo que se enseña.
fn destino(s: &mut Mpi3, p: &[u8]) -> Option<Destino> {
    let asa = le16(p, 0x08);
    let banderas = le16(p, 0x1c);
    // Los discos de un volumen vienen ocultos.
    if banderas & (APARATO_OCULTO | APARATO_CONTROLADORA) != 0 || banderas & APARATO_PRESENTE == 0 {
        return None;
    }
    let acceso = p.get(0x1b).copied().unwrap_or(0);
    if acceso != 0 {
        s.diario.anotar(format!("el aparato {:#06x} no se puede usar: estado de acceso {:#04x}", asa, acceso));
        return None;
    }
    let mundial = le64(p, 0x10);
    let propio = p.get(0x28..)?;
    let mut d = Destino {
        clave: mundial,
        asa: u32::from(asa),
        lugar: Lugar { puerto: u32::from(p.get(0x1a).copied().unwrap_or(0)), objetivo: u32::from(le16(p, 0x18)), unidad: 0 },
        ..Destino::default()
    };
    match p.get(0x27).copied().unwrap_or(0xff) {
        FORMA_SAS => {
            let info = le16(propio, 0x0a);
            if info & SAS_TIPO != SAS_APARATO_FINAL || info & (SAS_DESTINO_SSP | SAS_DESTINO_STP) == 0 {
                return None;
            }
            let sata = info & SAS_DESTINO_STP != 0;
            d.clave = le64(propio, 0x00);
            d.clase = Clase::Fisico;
            d.transporte = if sata { Transporte::Sata } else { Transporte::Sas };
            d.varios_lun = !sata;
            d.notas.push(format!(
                "gabinete {:#06x}, bahía {}, fy {}",
                le16(p, 0x0e),
                le16(p, 0x0c),
                propio.get(0x0c).copied().unwrap_or(0)
            ));
        }
        FORMA_PCIE => {
            if le16(propio, 0x06) & PCIE_TIPO != PCIE_NVME {
                return None;
            }
            d.clase = Clase::Nvme;
            d.transporte = Transporte::Nvme;
            let maximo = le32(propio, 0x08);
            if maximo >= 4096 {
                s.bytes_nvme = s.bytes_nvme.min(maximo);
            }
            d.notas.push(format!("NVMe, gabinete {:#06x}, bahía {}", le16(p, 0x0e), le16(p, 0x0c)));
        }
        FORMA_VOLUMEN => {
            let (nombre, bits) = match propio.first().copied().unwrap_or(0) {
                3 => ("óptimo", 0),
                2 => ("degradado", estado::DEGRADADA),
                1 => ("degradado en parte", estado::DEGRADADA),
                _ => ("fuera de línea", estado::CAIDA),
            };
            d.clase = Clase::Volumen;
            d.transporte = Transporte::Raid;
            d.estado = bits;
            d.notas.push(format!("volumen RAID tipo {}, {}", propio.get(1).copied().unwrap_or(0), nombre));
        }
        _ => return None,
    }
    if d.clave != 0 {
        d.identificador = d.clave.to_be_bytes().to_vec();
    } else {
        // Sin nombre mundial: el número que el firmware conserva.
        d.clave = u64::from(le16(p, 0x18));
    }
    Some(d)
}

pub fn destinos(s: &mut Mpi3) -> Result<Vec<Destino>, Fallo> {
    let mut lista = Vec::new();
    let mut asa = 0xffffu16;
    s.bytes_nvme = MAX_BYTES_NVME;
    // Cota: no hay más asas que estas.
    for _ in 0..4096 {
        let Some(p) = pagina_aparato(s, ASA_SIGUIENTE | u32::from(asa))? else { break };
        let siguiente = le16(&p, 0x08);
        if siguiente == asa {
            break;
        }
        asa = siguiente;
        if s.idas.contains(&asa) {
            continue;
        }
        if let Some(d) = destino(s, &p) {
            lista.push(d);
        }
    }
    // Los que se fueron sin haberse enseñado no tienen quien los olvide.
    let sueltas: Vec<u16> = s.idas.iter().copied().filter(|a| !s.listadas.contains(a)).collect();
    for a in sueltas {
        s.idas.retain(|&x| x != a);
        quitar(s, a);
    }
    s.listadas = lista.iter().map(|d| d.asa as u16).collect();
    Ok(lista)
}

fn mandar_tarea(s: &mut Mpi3, tipo: u8, asa: u32, lun: u64, etiqueta_abortada: u16) -> Result<(), Fallo> {
    let mut p = [0u8; 0x20];
    p[3] = FUNCION_TAREA;
    poner16(&mut p, 0x0a, asa as u16);
    poner16(&mut p, 0x0c, etiqueta_abortada);
    p[0x0e] = tipo;
    poner16(&mut p, 0x10, 1);
    poner(&mut p, 0x18, &lun.to_be_bytes());
    let r = s.administrar(&mut p, PLAZO_GESTION_US)?;
    let ioc = le16(&r, 0x0a) & 0x7fff;
    let codigo = r.get(0x14).copied().unwrap_or(0);
    // Completa, con éxito o encolada en el IOC.
    if ioc != mpi::IOC_BIEN || !matches!(codigo, 0x00 | 0x08 | 0x80) {
        let texto = format!("tarea {} al destino {:#x}: IOCStatus {:#06x}, respuesta {:#04x}", tipo, asa, ioc, codigo);
        return Err(Fallo::nuevo(Causa::Rechazado, texto));
    }
    Ok(())
}

pub fn tarea(s: &mut Mpi3, gestion: Gestion) -> Result<(), Fallo> {
    match gestion {
        Gestion::AbortarOrden { ficha, asa, lun } => mandar_tarea(s, TAREA_ABORTAR, asa, lun, ficha + 1),
        Gestion::ReiniciarUnidad { asa, lun } => mandar_tarea(s, TAREA_REINICIAR_LUN, asa, lun, 0xffff),
        Gestion::ReiniciarDestino { asa } => mandar_tarea(s, TAREA_REINICIAR_DESTINO, asa, 0, 0xffff),
    }
}

/// Devuelve al firmware el asa de un aparato que se fue: primero se le anulan
/// sus órdenes y después se le quita.
pub fn quitar(s: &mut Mpi3, asa: u16) {
    if let Err(f) = mandar_tarea(s, TAREA_REINICIAR_DESTINO, u32::from(asa), 0, 0xffff) {
        s.diario.anotar(format!("al quitar {:#06x}: {}", asa, f));
    }
    let mut p = unidad(0, QUITAR_APARATO, asa);
    let fin = s.administrar(&mut p, PLAZO_GESTION_US).and_then(|r| comprobar("IO UNIT CONTROL (quitar)", &r));
    if let Err(f) = fin {
        s.diario.avisar(format!("no se soltó el asa {:#06x}: {}", asa, f));
    }
}
