//! Los tres caminos: parche de ROM, cargador antiguo y cargador de los chips
//! con lista de versión.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_transporte::usb::Usb;
use bluetooth_transporte::vigilado::Vigilado;
use bluetooth_transporte::{Enlace, Preparado, armar_orden, esperar_paquete, leer_direccion, mandar, orden, texto_direccion};
use controlador::modulo::Diario;
use controlador::{Fallo, Firmware};

use crate::carga;
use crate::pcie::Pcie;
use crate::version::{self, Antigua, Nueva, Version};

const PARAMETROS_DE_ARRANQUE: u16 = 0xfc0d;
const FABRICACION: u16 = 0xfc11;
const AJUSTE: u16 = 0xfc8b;
const MASCARA: u16 = 0xfc52;
const BITS_DE_MASCARA: [u8; 8] = [0x87, 0x0c, 0, 0, 0, 0, 0, 0];
/// La dirección de fábrica de los chips sin la suya.
const SIN_DIRECCION: [u8; 6] = [0x00, 0x8b, 0x9e, 0x19, 0x03, 0x00];
const EN_CARGADOR: u8 = 0x06;
const EN_OPERACION: u8 = 0x23;

/// Lo que el enlace tiene que cambiar mientras habla con el cargador.
pub trait Intel: Enlace {
    fn en_cargador(&mut self, si: bool);
}

impl Intel for Vigilado<Usb> {
    fn en_cargador(&mut self, si: bool) {
        self.enlace().modo_cargador(si.then_some(carga::ENVIO_SEGURO));
    }
}

/// Por PCIe las colas son las mismas en las dos etapas.
impl Intel for Vigilado<Pcie> {
    fn en_cargador(&mut self, _si: bool) {}
}

pub fn preparar<E: Intel>(
    e: &mut E,
    diario: &mut Diario,
    firmware: &Firmware,
    reiniciar_antes: bool,
) -> Result<Preparado, Fallo> {
    e.en_cargador(false);
    if reiniciar_antes {
        orden(e, 0x0c03, &[], 2000).map_err(|f| f.en("HCI_Reset"))?;
    }
    let chip = match version::leer(e)? {
        Version::Antigua(v) if matches!(v.variante, 0x07 | 0x08) => rom(e, diario, firmware, &v)?,
        Version::Antigua(v) if matches!(v.variante, 0x0b | 0x0c | 0x11..=0x14) => antiguo(e, diario, firmware, &v)?,
        Version::Antigua(v) => {
            return Err(Fallo::no_soportado(&format!("la variante Intel {:#04x}", v.variante)));
        }
        Version::Nueva(v) => nuevo(e, diario, firmware, v)?,
    };
    let v = orden(e, 0x1001, &[], 2000).map_err(|f| f.en("leer la versión HCI"))?;
    let hci = v.first().copied().unwrap_or(0);
    match leer_direccion(e) {
        Ok(d) if d == SIN_DIRECCION || d == [0; 6] => {
            diario.avisar(format!("el chip no tiene dirección propia: {}", texto_direccion(d)));
        }
        Ok(d) => diario.anotar(format!("dirección {}", texto_direccion(d))),
        Err(f) => diario.avisar(format!("no se pudo leer la dirección: {f}")),
    }
    // Los sucesos de fabricante se piden otra vez después de cada HCI_Reset.
    let ajustes = armar_orden(MASCARA, &BITS_DE_MASCARA).into_iter().collect::<Vec<_>>();
    orden(e, MASCARA, &BITS_DE_MASCARA, 2000).map_err(|f| f.en("pedir los sucesos de fabricante"))?;
    Ok(Preparado { chip: format!("Intel {chip} (HCI {hci})"), ajustes })
}

/// Aplica los registros de un `.ddc`: largo, identificador y valor.
fn ajustar<E: Enlace>(e: &mut E, diario: &mut Diario, firmware: &Firmware, nombres: &[&str]) -> Result<(), Fallo> {
    let (nombre, datos) = match firmware.primero(nombres) {
        Ok(v) => v,
        Err(f) => {
            diario.avisar(format!("sin ajustes de fábrica: {f}"));
            return Ok(());
        }
    };
    let mut resto = datos.as_slice();
    while let [largo, ..] = resto {
        let total = usize::from(*largo) + 1;
        let Some(registro) = resto.get(..total).filter(|r| r.len() >= 3) else {
            return Err(Fallo::protocolo(format!("{nombre} tiene un registro cortado")));
        };
        orden(e, AJUSTE, registro, 2000).map_err(|f| f.en(nombre))?;
        resto = resto.get(total..).unwrap_or_default();
    }
    diario.anotar(String::from(nombre));
    Ok(())
}

/// Wilkins Peak y Stone Peak: en modo de fabricación se les mandan las órdenes
/// del `.bseq`, cada una con los sucesos que debe contestar.
fn rom<E: Enlace>(e: &mut E, diario: &mut Diario, firmware: &Firmware, v: &Antigua) -> Result<String, Fallo> {
    let chip = format!("ROM {:x}.{:x}", v.variante, v.revision);
    if v.parche != 0 {
        diario.anotar("el parche ya estaba puesto");
        return Ok(chip);
    }
    let propio = format!(
        "intel/ibt-hw-{:x}.{:x}.{:x}-fw-{:x}.{:x}.{:x}.{:x}.{:x}.bseq",
        v.plataforma, v.variante, v.revision, v.variante_fw, v.revision_fw, v.numero, v.semana, v.anio
    );
    let general = format!("intel/ibt-hw-{:x}.{:x}.bseq", v.plataforma, v.variante);
    let (nombre, datos) = match firmware.primero(&[&propio, &general]) {
        Ok(v) => v,
        Err(f) => {
            diario.avisar(format!("el chip sigue sin parche: {f}"));
            return Ok(chip);
        }
    };
    orden(e, FABRICACION, &[0x01, 0x00], 2000).map_err(|f| f.en("entrar en modo de fabricación"))?;
    let resultado = secuencia(e, &datos);
    // Al salir: 0 sin reinicio, 1 reinicia y descarta, 2 reinicia y aplica.
    let salida = match &resultado {
        Ok(true) => 2,
        Ok(false) => 0,
        Err(_) => 1,
    };
    orden(e, FABRICACION, &[0x00, salida], 2000).map_err(|f| f.en("salir del modo de fabricación"))?;
    resultado.map_err(|f| f.en(nombre))?;
    diario.anotar(String::from(nombre));
    Ok(chip)
}

/// Devuelve si el archivo trae parches que hay que activar.
fn secuencia<E: Enlace>(e: &mut E, mut r: &[u8]) -> Result<bool, Fallo> {
    let cortado = || Fallo::protocolo("la secuencia está cortada o mal formada");
    let mut activar = false;
    while !r.is_empty() {
        // 0x01: una orden (código, largo y parámetros).
        let [0x01, c0, c1, largo, resto @ ..] = r else { return Err(cortado()) };
        let parametros = resto.get(..usize::from(*largo)).ok_or_else(cortado)?;
        r = resto.get(parametros.len()..).unwrap_or_default();
        let codigo = u16::from_le_bytes([*c0, *c1]);
        activar |= codigo == 0xfc8e;
        // 0x02: los sucesos esperados (código, largo y cuerpo).
        let mut esperados = Vec::new();
        while let [0x02, _, n, ..] = r {
            let suceso = r.get(1..3 + usize::from(*n)).ok_or_else(cortado)?;
            esperados.push(suceso);
            r = r.get(1 + suceso.len()..).unwrap_or_default();
        }
        if esperados.is_empty() {
            return Err(cortado());
        }
        mandar(e, codigo, parametros)?;
        for esperado in esperados {
            let llego = esperar_paquete(e, "el suceso de una orden del parche", 2000, |p| Some(p.datos.clone()))?;
            if llego != esperado {
                return Err(Fallo::protocolo(format!("a la orden {codigo:#06x} contestó {llego:02x?}")));
            }
        }
    }
    Ok(activar)
}

/// Sandy Peak a Jefferson Peak: cargador con parámetros de arranque.
fn antiguo<E: Intel>(e: &mut E, diario: &mut Diario, firmware: &Firmware, v: &Antigua) -> Result<String, Fallo> {
    let chip = format!("variante {:#04x}", v.variante);
    let dev = v.variante_fw;
    if dev != EN_CARGADOR && dev != EN_OPERACION {
        return Err(Fallo::no_soportado(&format!("el firmware Intel de variante {dev:#04x}")));
    }
    let raiz = if matches!(v.variante, 0x0b | 0x0c) {
        // El nombre lleva la revisión del aparato, que dicen los parámetros;
        // en operación ya no se puede preguntar.
        None
    } else {
        Some(format!("intel/ibt-{}-{}-{}", v.variante, v.revision, v.revision_fw))
    };
    if dev == EN_OPERACION {
        if let Some(raiz) = raiz {
            ajustar(e, diario, firmware, &[&format!("{raiz}.ddc")])?;
        }
        return Ok(chip);
    }
    e.en_cargador(true);
    let p = orden(e, PARAMETROS_DE_ARRANQUE, &[], 2000).map_err(|f| f.en("leer los parámetros de arranque"))?;
    let (Some(&[r0, r1]), Some(&cce)) = (p.get(3..5), p.get(20)) else {
        return Err(Fallo::protocolo(format!("los parámetros de arranque llegaron como {p:02x?}")));
    };
    if cce != 0 {
        return Err(Fallo::no_soportado("un chip Intel con el arranque limitado"));
    }
    let raiz = raiz.unwrap_or_else(|| format!("intel/ibt-{}-{}", v.variante, u16::from_le_bytes([r0, r1])));
    let nombre = format!("{raiz}.sfi");
    let datos = firmware.leer(&nombre)?;
    let (direccion, version) = carga::marca(&datos).unwrap_or((0, [0; 3]));
    // Desde Thunder Peak se puede saber si ya está cargado.
    let cargado = !matches!(v.variante, 0x0b | 0x0c) && version == [v.numero, v.semana, v.anio];
    if !cargado {
        if let Err(f) = carga::bajar(e, &datos, v.variante, 0) {
            let _ = carga::al_cargador(e);
            return Err(f.en(&nombre));
        }
    }
    carga::arrancar(e, direccion).map_err(|f| f.en(&nombre))?;
    e.en_cargador(false);
    diario.anotar(nombre);
    ajustar(e, diario, firmware, &[&format!("{raiz}.ddc")])?;
    Ok(chip)
}

/// Carga la imagen que toca según la versión y la arranca.
fn etapa<E: Intel>(e: &mut E, diario: &mut Diario, firmware: &Firmware, v: &Nueva) -> Result<(), Fallo> {
    e.en_cargador(true);
    let nombres = v.nombres("sfi");
    let nombres: Vec<&str> = nombres.iter().map(String::as_str).collect();
    let (nombre, datos) = firmware.primero(&nombres)?;
    let (direccion, version) =
        carga::marca(&datos).ok_or_else(|| Fallo::protocolo(format!("{nombre} no dice dónde arranca")))?;
    if version != v.minima {
        if let Err(f) = carga::bajar(e, &datos, v.variante(), v.firma) {
            let _ = carga::al_cargador(e);
            return Err(f.en(nombre));
        }
    }
    carga::arrancar(e, direccion).map_err(|f| f.en(nombre))?;
    e.en_cargador(false);
    diario.anotar(String::from(nombre));
    Ok(())
}

fn leer_nueva<E: Enlace>(e: &mut E) -> Result<Nueva, Fallo> {
    match version::leer(e)? {
        Version::Nueva(v) => Ok(v),
        Version::Antigua(_) => Err(Fallo::protocolo("la versión cambió de formato tras arrancar")),
    }
}

/// Solar y posteriores: el cargador admite una imagen intermedia (desde
/// BlazarI) y la operativa.
fn nuevo<E: Intel>(e: &mut E, diario: &mut Diario, firmware: &Firmware, mut v: Nueva) -> Result<String, Fallo> {
    let variante = v.variante();
    if v.plataforma() != version::PLATAFORMA || !matches!(variante, 0x17..=0x19 | 0x1b..=0x23) {
        return Err(Fallo::no_soportado(&format!("el chip Intel {:#010x}", v.cnvi_bt)));
    }
    if v.cce_limitado != 0 {
        return Err(Fallo::no_soportado("un chip Intel con el arranque limitado"));
    }
    if v.imagen != version::OPERATIVA && v.sin_direccion {
        diario.avisar("el chip no tiene dirección grabada");
    }
    // Como mucho dos imágenes: intermedia y operativa.
    let mut etapas = 0;
    while matches!(v.imagen, version::CARGADOR | version::INTERMEDIA) {
        etapas += 1;
        if etapas > 2 {
            return Err(Fallo::protocolo(format!("el chip sigue en la imagen {} tras cargar dos", v.imagen)));
        }
        etapa(e, diario, firmware, &v)?;
        v = leer_nueva(e)?;
    }
    let nombres: Vec<String> = v.nombres("ddc");
    let nombres: Vec<&str> = nombres.iter().map(String::as_str).collect();
    ajustar(e, diario, firmware, &nombres)?;
    Ok(format!("variante {variante:#04x}"))
}
