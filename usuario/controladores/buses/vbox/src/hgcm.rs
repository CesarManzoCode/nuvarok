//! HGCM: las llamadas a los servicios de VirtualBox (portapapeles, carpetas
//! compartidas, arrastrar). Cada llamada tiene su propia memoria con la
//! cabecera, los parámetros, las listas de páginas y los datos; el anfitrión la
//! marca hecha cuando termina, que puede ser mucho después.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::dma::barrera;
use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Fallo, espera};

use crate::vmmdev::{self, CABECERA, Vmmdev};

/// El pedido quedó en manos del servicio.
const SIGUE: i32 = 2903;
const HECHO: u32 = 1;
const BANDERAS: usize = CABECERA;
const RESULTADO: usize = CABECERA + 4;
const CLIENTE: usize = CABECERA + 8;
const PARAMETROS: usize = 44;
const PARAMETRO: usize = 16;
const MAX_PARAMETROS: usize = 16;
const PAGINA: usize = 4096;
/// Los datos de una llamada, entre todos sus parámetros.
pub const MAX_DATOS: usize = 200 * 1024;

const TIPO_32: u32 = 1;
const TIPO_64: u32 = 2;
const TIPO_PAGINAS: u32 = 10;
/// Un puntero vacío no puede ir como lista de páginas (el anfitrión exige al
/// menos una): va como puntero lineal de largo cero, según su sentido.
const TIPO_VACIO_AMBOS: u32 = 4;
const TIPO_VACIO_ENTRA: u32 = 5;
const TIPO_VACIO_SALE: u32 = 6;
const AL_ANFITRION: u32 = 1;
const DEL_ANFITRION: u32 = 2;

/// Las clases de parámetro en la carga de la operación.
pub const P_32: u8 = 1;
pub const P_64: u8 = 2;
pub const P_ENTRA: u8 = 3;
pub const P_SALE: u8 = 4;
pub const P_AMBOS: u8 = 5;

enum Parametro {
    Entero32,
    Entero64,
    /// Dónde está en la memoria de la llamada, cuánto cabe y si vuelve.
    Tramo { en: usize, largo: usize, vuelve: bool },
}

pub struct Llamada {
    memoria: Coherente,
    parametros: Vec<(u8, Parametro)>,
}

fn u32_en(b: &[u8], d: usize) -> Result<u32, Fallo> {
    let v = b.get(d..d + 4).and_then(|v| v.try_into().ok());
    v.map(u32::from_le_bytes).ok_or_else(|| Fallo::protocolo("una llamada de HGCM cortada"))
}

/// Conecta con un servicio por su nombre; devuelve el número de cliente.
pub fn conectar(v: &Vmmdev, dma: &Dma, nombre: &[u8]) -> Result<u32, Fallo> {
    const LARGO: usize = CABECERA + 8 + 4 + 128 + 4;
    if nombre.len() >= 128 {
        return Err(Fallo::nuevo(Causa::Argumento, "un nombre de servicio demasiado largo"));
    }
    let m = dma.coherente(LARGO)?;
    m.poner_cero(0, LARGO);
    m.copiar_a(0, &vmmdev::cabecera(vmmdev::HGCM_CONECTAR, LARGO));
    // 2: un servicio del propio anfitrión.
    m.escribir::<u32>(CABECERA + 8, 2u32.to_le());
    m.copiar_a(CABECERA + 12, nombre);
    esperar(v, &m, "conectar con un servicio de VirtualBox")?;
    Ok(u32::from_le(m.leer32(LARGO - 4)))
}

pub fn desconectar(v: &Vmmdev, dma: &Dma, cliente: u32) -> Result<(), Fallo> {
    const LARGO: usize = CABECERA + 8 + 4;
    let m = dma.coherente(LARGO)?;
    m.poner_cero(0, LARGO);
    m.copiar_a(0, &vmmdev::cabecera(vmmdev::HGCM_DESCONECTAR, LARGO));
    m.escribir::<u32>(CLIENTE, cliente.to_le());
    esperar(v, &m, "soltar un servicio de VirtualBox")
}

/// Un pedido corto de HGCM, de principio a fin.
fn esperar(v: &Vmmdev, m: &Coherente, que: &str) -> Result<(), Fallo> {
    let mut codigo = v.enviar(m)?;
    if codigo == SIGUE {
        if !espera::hasta(2_000_000, || u32::from_le(m.leer32(BANDERAS)) & HECHO != 0) {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("VirtualBox no terminó de {}", que)));
        }
        barrera();
        codigo = m.leer32(RESULTADO) as i32;
    }
    if codigo < 0 {
        return Err(Fallo::nuevo(Causa::Rechazado, format!("VirtualBox no dejó {} (código {})", que, codigo)));
    }
    Ok(())
}

impl Llamada {
    /// Arma una llamada desde la carga de la operación: cliente, función, cuántos
    /// parámetros y cada uno.
    pub fn armar(dma: &Dma, carga: &[u8]) -> Result<Llamada, Fallo> {
        let mal = || Fallo::nuevo(Causa::Argumento, "una llamada de HGCM mal armada");
        let (cliente, funcion, cuantos) = (u32_en(carga, 0)?, u32_en(carga, 4)?, u32_en(carga, 8)? as usize);
        if cuantos > MAX_PARAMETROS {
            return Err(mal());
        }
        // Primero se mide: (clase, valor o largo, datos de entrada).
        let mut pedidos: Vec<(u8, u64, &[u8])> = Vec::new();
        let mut d = 12;
        let mut datos = 0usize;
        for _ in 0..cuantos {
            let clase = *carga.get(d).ok_or_else(mal)?;
            d += 1;
            match clase {
                P_32 => {
                    pedidos.push((clase, u64::from(u32_en(carga, d)?), &[]));
                    d += 4;
                }
                P_64 => {
                    let v = carga.get(d..d + 8).and_then(|v| v.try_into().ok()).ok_or_else(mal)?;
                    pedidos.push((clase, u64::from_le_bytes(v), &[]));
                    d += 8;
                }
                P_ENTRA | P_SALE | P_AMBOS => {
                    let largo = u32_en(carga, d)? as usize;
                    d += 4;
                    if largo > MAX_DATOS {
                        return Err(mal());
                    }
                    let entrada = if clase == P_SALE {
                        &[]
                    } else {
                        let e = carga.get(d..d + largo).ok_or_else(mal)?;
                        d += largo;
                        e
                    };
                    datos = datos.saturating_add(largo.next_multiple_of(PAGINA));
                    pedidos.push((clase, largo as u64, entrada));
                }
                _ => return Err(mal()),
            }
        }
        if datos > MAX_DATOS + MAX_PARAMETROS * PAGINA {
            return Err(mal());
        }
        // La cabecera, los parámetros y sus listas de páginas.
        let listas = PARAMETROS + cuantos * PARAMETRO;
        let mut en_listas = 0;
        for &(clase, largo, _) in &pedidos {
            if clase >= P_ENTRA && largo > 0 {
                en_listas += 8 + 8 * (largo as usize).div_ceil(PAGINA);
            }
        }
        let largo_pedido = listas + en_listas;
        let base_datos = largo_pedido.next_multiple_of(PAGINA);
        let memoria = dma.coherente(base_datos + datos.max(PAGINA))?;
        memoria.poner_cero(0, base_datos + datos.max(PAGINA));
        memoria.copiar_a(0, &vmmdev::cabecera(vmmdev::HGCM_LLAMAR, largo_pedido));
        memoria.escribir::<u32>(CLIENTE, cliente.to_le());
        memoria.escribir::<u32>(CLIENTE + 4, funcion.to_le());
        memoria.escribir::<u32>(CLIENTE + 8, (cuantos as u32).to_le());
        let mut parametros = Vec::with_capacity(cuantos);
        let (mut lista, mut dato) = (listas, base_datos);
        for (i, &(clase, valor, entrada)) in pedidos.iter().enumerate() {
            let mut p = [0u8; PARAMETRO];
            let parametro = match clase {
                P_32 => {
                    p[0..4].copy_from_slice(&TIPO_32.to_le_bytes());
                    p[4..8].copy_from_slice(&(valor as u32).to_le_bytes());
                    Parametro::Entero32
                }
                P_64 => {
                    p[0..4].copy_from_slice(&TIPO_64.to_le_bytes());
                    p[4..12].copy_from_slice(&valor.to_le_bytes());
                    Parametro::Entero64
                }
                _ => {
                    let largo = valor as usize;
                    let tipo = match clase {
                        _ if largo > 0 => TIPO_PAGINAS,
                        P_ENTRA => TIPO_VACIO_ENTRA,
                        P_SALE => TIPO_VACIO_SALE,
                        _ => TIPO_VACIO_AMBOS,
                    };
                    p[0..4].copy_from_slice(&tipo.to_le_bytes());
                    p[4..8].copy_from_slice(&(largo as u32).to_le_bytes());
                    if largo > 0 {
                        p[8..12].copy_from_slice(&(lista as u32).to_le_bytes());
                        let paginas = largo.div_ceil(PAGINA);
                        let mut direcciones = Vec::with_capacity(8 + 8 * paginas);
                        let sentido = match clase {
                            P_ENTRA => AL_ANFITRION,
                            P_SALE => DEL_ANFITRION,
                            _ => AL_ANFITRION | DEL_ANFITRION,
                        };
                        direcciones.extend_from_slice(&sentido.to_le_bytes());
                        direcciones.extend_from_slice(&0u16.to_le_bytes());
                        direcciones.extend_from_slice(&(paginas as u16).to_le_bytes());
                        for n in 0..paginas {
                            direcciones.extend_from_slice(&memoria.bus_en(dato + n * PAGINA).to_le_bytes());
                        }
                        memoria.copiar_a(lista, &direcciones);
                        lista += direcciones.len();
                        memoria.copiar_a(dato, entrada);
                    }
                    let en = dato;
                    dato += largo.next_multiple_of(PAGINA);
                    Parametro::Tramo { en, largo, vuelve: clase != P_ENTRA }
                }
            };
            memoria.copiar_a(PARAMETROS + i * PARAMETRO, &p);
            parametros.push((clase, parametro));
        }
        Ok(Llamada { memoria, parametros })
    }

    /// La manda. Devuelve `true` si ya terminó.
    pub fn lanzar(&mut self, v: &Vmmdev) -> Result<bool, Fallo> {
        let codigo = v.enviar(&self.memoria)?;
        if codigo == SIGUE {
            return Ok(self.hecha());
        }
        // No quedó en manos de nadie: el resultado ya está.
        self.memoria.escribir::<u32>(RESULTADO, (codigo as u32).to_le());
        self.memoria.escribir::<u32>(BANDERAS, HECHO.to_le());
        Ok(true)
    }

    pub fn hecha(&self) -> bool {
        u32::from_le(self.memoria.leer32(BANDERAS)) & HECHO != 0
    }

    /// Lo que se le contesta a quien llamó: hecho, resultado y cada parámetro.
    pub fn respuesta(&self) -> Vec<u8> {
        barrera();
        let mut r = alloc::vec![1u8];
        r.extend_from_slice(&u32::from_le(self.memoria.leer32(RESULTADO)).to_le_bytes());
        for (i, (clase, p)) in self.parametros.iter().enumerate() {
            r.push(*clase);
            let base = PARAMETROS + i * PARAMETRO;
            match p {
                Parametro::Entero32 => r.extend_from_slice(&u32::from_le(self.memoria.leer32(base + 4)).to_le_bytes()),
                Parametro::Entero64 => {
                    let mut v = [0u8; 8];
                    self.memoria.copiar_de(base + 4, &mut v);
                    r.extend_from_slice(&v);
                }
                &Parametro::Tramo { en, largo, vuelve } => {
                    // El anfitrión dice en el parámetro cuánto puso.
                    let dicho = u32::from_le(self.memoria.leer32(base + 4)) as usize;
                    if vuelve {
                        let n = dicho.min(largo);
                        r.extend_from_slice(&(dicho as u32).to_le_bytes());
                        r.extend_from_slice(&(n as u32).to_le_bytes());
                        let desde = r.len();
                        r.resize(desde + n, 0);
                        self.memoria.copiar_de(en, &mut r[desde..]);
                    }
                }
            }
        }
        r
    }

    /// Le pide al anfitrión que la olvide.
    pub fn cancelar(&self, v: &mut Vmmdev) -> Result<(), Fallo> {
        let mut cuerpo = self.memoria.bus().to_le_bytes();
        v.pedir(vmmdev::HGCM_CANCELAR, &mut cuerpo)
    }
}
