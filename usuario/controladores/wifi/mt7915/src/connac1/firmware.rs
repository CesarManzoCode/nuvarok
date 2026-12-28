//! La descarga del firmware connac1. El MT7615 carga un parche de ROM y dos
//! imágenes (la del procesador de la radio y la del de datos); el MT7663, un
//! parche y una imagen de varias regiones.

use alloc::format;
use alloc::string::String;

use controlador::{Fallo, espera};
use mediatek_wifi::bytes::{self, Escritor};
use mediatek_wifi::mcu::{Mcu, Mensajero, Orden, PLAZO_ARRANQUE, cmd, texto};

/// Trozos en que se descarga: con la cabecera de la orden llenan 4096 bytes.
const TROZO: usize = 4032;
/// El byte de estado de las respuestas del semáforo y del fin del parche.
const ESTADO: usize = 24;

fn pedir(mcu: &mut Mcu, t: &mut dyn Mensajero, orden: u8, cuerpo: &[u8]) -> Result<u8, Fallo> {
    let r = mcu.pedir(t, Orden::Simple(orden), cuerpo, PLAZO_ARRANQUE)?;
    bytes::byte(&r, ESTADO).ok_or_else(|| Fallo::protocolo("respuesta corta del MCU al cargar el firmware"))
}

/// Anuncia una región (dirección, largo y modo) y la manda.
fn region(mcu: &mut Mcu, t: &mut dyn Mensajero, direccion: u32, datos: &[u8], modo: u32) -> Result<(), Fallo> {
    let mut e = Escritor::nuevo();
    e.le32(direccion).le32(datos.len() as u32).le32(modo);
    mcu.pedir(t, Orden::Simple(cmd::TARGET_ADDRESS_LEN_REQ), &e.fin(), PLAZO_ARRANQUE)?;
    for parte in datos.chunks(TROZO) {
        mcu.trozo(t, parte)?;
    }
    Ok(())
}

/// El modo de una región según lo que dice su cola: cifrado, clave y vector.
fn modo(rasgos: u8) -> u32 {
    let mut m = 1u32 << 31 | u32::from((rasgos >> 1) & 3) << 1;
    if rasgos & 1 != 0 {
        m |= 1 | 1 << 3;
    }
    m
}

fn arrancar(mcu: &mut Mcu, t: &mut dyn Mensajero, opcion: u32, direccion: u32) -> Result<(), Fallo> {
    let mut e = Escritor::nuevo();
    e.le32(opcion).le32(direccion);
    mcu.pedir(t, Orden::Simple(cmd::FW_START_REQ), &e.fin(), PLAZO_ARRANQUE).map(|_| ())
}

/// El parche de ROM: cabecera de 30 bytes (fecha, plataforma, versiones y suma)
/// y los datos, que van en `direccion`.
pub fn parche(mcu: &mut Mcu, t: &mut dyn Mensajero, nombre: &str, imagen: &[u8], direccion: u32) -> Result<String, Fallo> {
    let datos = imagen.get(30..).filter(|d| !d.is_empty()).ok_or_else(|| Fallo::protocolo(format!("{}: más corto que su cabecera", nombre)))?;
    // El semáforo: 1 ya está cargado, 2 es nuestro, 0 lo tiene otro.
    let mut estado = 0;
    let mut error = None;
    espera::hasta(5_000_000, || match pedir(mcu, t, cmd::PATCH_SEM_CONTROL, &1u32.to_le_bytes()) {
        Ok(e) => {
            estado = e;
            if e == 0 {
                espera::pausa_ms(100);
            }
            e != 0
        }
        Err(f) => {
            error = Some(f);
            true
        }
    });
    if let Some(f) = error {
        return Err(f);
    }
    match estado {
        1 => return Ok(format!("{}: el parche ya estaba cargado", nombre)),
        2 => {}
        otro => return Err(Fallo::protocolo(format!("{}: el semáforo del parche contestó {}", nombre, otro))),
    }
    let mut cargar = || -> Result<(), Fallo> {
        region(mcu, t, direccion, datos, 1 << 31)?;
        mcu.pedir(t, Orden::Simple(cmd::PATCH_FINISH_REQ), &[0; 4], PLAZO_ARRANQUE).map(|_| ())
    };
    let r = cargar();
    // El semáforo se suelta haya ido bien o mal.
    let suelta = pedir(mcu, t, cmd::PATCH_SEM_CONTROL, &0u32.to_le_bytes());
    r?;
    match suelta? {
        3 => Ok(format!("{}: parche de {}", nombre, imagen.get(..16).map(texto).unwrap_or_default())),
        otro => Err(Fallo::protocolo(format!("{}: soltar el semáforo del parche contestó {}", nombre, otro))),
    }
}

/// Una imagen del MT7615: las regiones van seguidas desde el principio y al
/// final hay una cola de 36 bytes por cada una. `cr4`: la del procesador de
/// datos.
pub fn ram_7615(mcu: &mut Mcu, t: &mut dyn Mensajero, nombre: &str, imagen: &[u8], cr4: bool) -> Result<String, Fallo> {
    const COLA: usize = 36;
    let mal = |que: &str| Fallo::protocolo(format!("{}: {}", nombre, que));
    let regiones = if cr4 { 1 } else { 2 };
    let tabla = imagen.len().checked_sub(regiones * COLA).ok_or_else(|| mal("más corto que sus colas"))?;
    let mut desde = 0usize;
    let mut arranque = 0;
    for i in 0..regiones {
        let r = tabla + i * COLA;
        let (Some(direccion), Some(rasgos), Some(largo)) = (bytes::le32(imagen, r), bytes::byte(imagen, r + 5), bytes::le32(imagen, r + 32)) else {
            return Err(mal("cola cortada"));
        };
        // Cuatro bytes de suma detrás de los datos.
        let fin = (largo as usize).checked_add(4).and_then(|n| desde.checked_add(n)).filter(|f| *f <= tabla).ok_or_else(|| mal("una región que se sale del archivo"))?;
        if i == 0 {
            arranque = direccion;
        }
        let m = modo(rasgos) | if cr4 { 1 << 4 } else { 0 };
        region(mcu, t, direccion, &imagen[desde..fin], m)?;
        desde = fin;
    }
    if cr4 {
        arrancar(mcu, t, 4, 0)?;
    } else {
        arrancar(mcu, t, 1, arranque)?;
    }
    let version = imagen.get(tabla + 8..tabla + 18).map(texto).unwrap_or_default();
    let fecha = imagen.get(tabla + 18..tabla + 33).map(texto).unwrap_or_default();
    Ok(format!("{}: versión {} de {}", nombre, version, fecha))
}

/// La imagen del MT7663: una cola común de 36 bytes al final y antes una de 40
/// por región.
pub fn ram_7663(mcu: &mut Mcu, t: &mut dyn Mensajero, nombre: &str, imagen: &[u8]) -> Result<String, Fallo> {
    const COLA: usize = 36;
    const REGION: usize = 40;
    let mal = |que: &str| Fallo::protocolo(format!("{}: {}", nombre, que));
    let cola = imagen.len().checked_sub(COLA).ok_or_else(|| mal("más corto que su cola"))?;
    let regiones = usize::from(bytes::byte(imagen, cola + 2).ok_or_else(|| mal("cola cortada"))?);
    let tabla = cola.checked_sub(regiones * REGION).ok_or_else(|| mal("dice más regiones de las que caben"))?;
    let mut desde = 0usize;
    let mut arranque = None;
    for i in 0..regiones {
        let r = tabla + i * REGION;
        let (Some(direccion), Some(largo), Some(rasgos)) = (bytes::le32(imagen, r + 16), bytes::le32(imagen, r + 20), bytes::byte(imagen, r + 24)) else {
            return Err(mal("región cortada"));
        };
        let fin = desde.checked_add(largo as usize).filter(|f| *f <= tabla).ok_or_else(|| mal("una región que se sale del archivo"))?;
        if rasgos & 0x20 != 0 {
            arranque = Some(direccion);
        }
        region(mcu, t, direccion, &imagen[desde..fin], modo(rasgos))?;
        desde = fin;
    }
    // Calibrar después (2) y, si alguna región lo dice, arrancar en ella (1).
    arrancar(mcu, t, 2 | u32::from(arranque.is_some()), arranque.unwrap_or(0))?;
    let version = imagen.get(cola + 7..cola + 17).map(texto).unwrap_or_default();
    let fecha = imagen.get(cola + 17..cola + 32).map(texto).unwrap_or_default();
    Ok(format!("{}: versión {} de {}", nombre, version, fecha))
}
