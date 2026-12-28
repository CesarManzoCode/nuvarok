//! El servidor HGFS que recibe lo que VMware copia al arrastrar archivos a la
//! ventana. No escribe en disco: cada archivo sale como sucesos y quien está en
//! el escritorio lo guarda. Entiende la sesión (versión 4 de la cabecera) y las
//! operaciones de la versión 3 que sirven para copiar hacia aquí. Los datos, en
//! I-084.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::integracion::{Suceso, TAMANO_DESCONOCIDO, nombre_valido};

/// Lo que se anuncia que cabe en un paquete (el canal de mensajes admite 64 KiB).
const MAX_PAQUETE: u32 = 60 * 1024;
const MAX_ENTRADAS: usize = 1024;
/// La carpeta donde el anfitrión cree que escribe, bajo la raíz compartida.
const CARPETA: [&str; 3] = ["root", "tmp", "nv-arrastre"];

/// `HGFS_OP_*`.
const OP_ABRIR: u32 = 24;
const OP_ESCRIBIR: u32 = 26;
const OP_CERRAR: u32 = 27;
const OP_ATRIBUTOS: u32 = 31;
const OP_PONER_ATRIBUTOS: u32 = 32;
const OP_CREAR_DIRECTORIO: u32 = 33;
const OP_VOLUMEN: u32 = 37;
const OP_CREAR_SESION: u32 = 41;
const OP_CERRAR_SESION: u32 = 42;
const ATENDIDAS: [u32; 9] = [
    OP_ABRIR,
    OP_ESCRIBIR,
    OP_CERRAR,
    OP_ATRIBUTOS,
    OP_PONER_ATRIBUTOS,
    OP_CREAR_DIRECTORIO,
    OP_VOLUMEN,
    OP_CREAR_SESION,
    OP_CERRAR_SESION,
];
/// `HGFS_OP_NEW_HEADER`, donde la cabecera vieja lleva la operación.
const CABECERA_NUEVA: u32 = 0xff;
const LARGO_CABECERA: usize = 52;
/// `HGFS_PACKET_FLAG_REPLY`.
const ES_RESPUESTA: u32 = 2;
/// `HGFS_STATUS_*`.
const BIEN: u32 = 0;
const NO_EXISTE: u32 = 1;
const MANIJA_INVALIDA: u32 = 2;
const EXISTE: u32 = 4;
const PROTOCOLO: u32 = 7;
const SIN_ACCESO: u32 = 8;
const NOMBRE_INVALIDO: u32 = 9;
const SIN_ESPACIO: u32 = 12;
const SIN_SOPORTE: u32 = 13;
const ARGUMENTO: u32 = 15;
/// `HGFS_OPEN_CREATE` y siguientes; los de antes exigen que exista.
const CREAR: u32 = 2;
const CREAR_SOLO_NUEVO: u32 = 3;
const CREAR_VACIO: u32 = 4;
/// `HGFS_SESSION_MAXPACKETSIZE_VALID` y `HGFS_OP_CAPFLAG_IS_SUPPORTED`.
const VALE_EL_MAXIMO: u32 = 1;
const ADMITIDA: u32 = 1;
/// `HGFS_FILE_NAME_USE_FILE_DESC`.
const POR_MANIJA: u32 = 1;
const SESION: u64 = 1;
/// El espacio libre que se dice; lo que de verdad cabe se ve al guardar.
const LIBRE: u64 = 1 << 40;

enum Entrada {
    Directorio,
    Archivo { numero: u32, escrito: u64, terminado: bool },
}

#[derive(Default)]
pub struct Servidor {
    /// El número de la copia en curso, que da nombre a su carpeta.
    copia: u32,
    abierta: bool,
    entradas: BTreeMap<String, Entrada>,
    manijas: BTreeMap<u32, String>,
    siguiente: u32,
}

fn u32_en(d: &[u8], en: usize) -> Result<u32, u32> {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).ok_or(PROTOCOLO)
}

fn u64_en(d: &[u8], en: usize) -> Result<u64, u32> {
    d.get(en..en + 8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).ok_or(PROTOCOLO)
}

/// Los atributos (`HgfsAttrV2`): máscara, tipo, tamaño y permisos del dueño.
fn atributos(directorio: bool, tamano: u64) -> Vec<u8> {
    let mut a = alloc::vec![0u8; 104];
    // Valen el tipo, el tamaño y los permisos de dueño, grupo y otros.
    a[..8].copy_from_slice(&(1u64 | 2 | 1 << 7 | 1 << 8 | 1 << 9).to_le_bytes());
    a[8..12].copy_from_slice(&u32::from(directorio).to_le_bytes());
    a[12..20].copy_from_slice(&tamano.to_le_bytes());
    a[53] = if directorio { 7 } else { 6 };
    a
}

/// Número de pedido, operación, sesión y cuerpo de un paquete con la cabecera
/// nueva.
fn leer_cabecera(paquete: &[u8]) -> Result<(u32, u32, u64, &[u8]), u32> {
    let total = u32_en(paquete, 12)? as usize;
    let cabecera = u32_en(paquete, 16)? as usize;
    let cuerpo = paquete.get(cabecera..total).filter(|_| cabecera >= LARGO_CABECERA).ok_or(PROTOCOLO)?;
    Ok((u32_en(paquete, 20)?, u32_en(paquete, 24)?, u64_en(paquete, 44)?, cuerpo))
}

impl Servidor {
    /// Empieza una copia y devuelve el nombre de su carpeta como lo espera el
    /// anfitrión: partes separadas por ceros.
    pub fn empezar(&mut self, sucesos: &mut Vec<Suceso>) -> Vec<u8> {
        self.terminar(false, sucesos);
        self.copia = self.copia.wrapping_add(1);
        self.abierta = true;
        let mut nombre = CARPETA.join("\0");
        nombre.push_str(&format!("\0{}", self.copia));
        nombre.into_bytes()
    }

    /// La copia acabó (`completo`) o se abandona.
    pub fn terminar(&mut self, completo: bool, sucesos: &mut Vec<Suceso>) {
        for entrada in core::mem::take(&mut self.entradas).into_values() {
            if let Entrada::Archivo { numero, terminado: false, .. } = entrada {
                sucesos.push(Suceso::Termina { archivo: numero, completo });
            }
        }
        self.manijas.clear();
        self.abierta = false;
    }

    /// La ruta dentro de la carpeta de la copia (vacía: la carpeta misma).
    fn ruta(&self, nombre: &[u8]) -> Result<String, u32> {
        let nombre = core::str::from_utf8(nombre).map_err(|_| NOMBRE_INVALIDO)?;
        let mut partes = nombre.split('\0').filter(|p| !p.is_empty());
        let copia = format!("{}", self.copia);
        for esperada in CARPETA.iter().copied().chain([copia.as_str()]) {
            if partes.next() != Some(esperada) {
                return Err(SIN_ACCESO);
            }
        }
        let partes: Vec<&str> = partes.collect();
        if !self.abierta || partes.iter().any(|p| !nombre_valido(p)) {
            return Err(SIN_ACCESO);
        }
        Ok(partes.join("/"))
    }

    /// El `HgfsFileNameV3` que empieza en `en`.
    fn nombre_en(&self, cuerpo: &[u8], en: usize) -> Result<String, u32> {
        let largo = u32_en(cuerpo, en)? as usize;
        if u32_en(cuerpo, en + 4)? & POR_MANIJA != 0 {
            return self.manijas.get(&u32_en(cuerpo, en + 12)?).cloned().ok_or(MANIJA_INVALIDA);
        }
        let desde = en + 16;
        let nombre = desde.checked_add(largo).and_then(|hasta| cuerpo.get(desde..hasta)).ok_or(PROTOCOLO)?;
        self.ruta(nombre)
    }

    fn abrir(&mut self, cuerpo: &[u8], sucesos: &mut Vec<Suceso>) -> Result<Vec<u8>, u32> {
        let banderas = u32_en(cuerpo, 12)?;
        let ruta = self.nombre_en(cuerpo, 64)?;
        match self.entradas.get(&ruta) {
            Some(Entrada::Directorio) => return Err(ARGUMENTO),
            Some(_) if banderas == CREAR_SOLO_NUEVO => return Err(EXISTE),
            Some(_) => {}
            None if ruta.is_empty() => return Err(ARGUMENTO),
            None if !matches!(banderas, CREAR | CREAR_SOLO_NUEVO | CREAR_VACIO) => return Err(NO_EXISTE),
            None => {
                if self.entradas.len() >= MAX_ENTRADAS {
                    return Err(SIN_ESPACIO);
                }
                // La carpeta «Recibidos» es plana: la ruta va en el nombre.
                let nombre = ruta.replace('/', " - ");
                if !nombre_valido(&nombre) {
                    return Err(NOMBRE_INVALIDO);
                }
                self.siguiente = self.siguiente.wrapping_add(1);
                let numero = self.siguiente;
                sucesos.push(Suceso::Empieza { archivo: numero, nombre, tamano: TAMANO_DESCONOCIDO });
                self.entradas.insert(ruta.clone(), Entrada::Archivo { numero, escrito: 0, terminado: false });
            }
        }
        self.siguiente = self.siguiente.wrapping_add(1);
        let manija = self.siguiente;
        if self.manijas.len() >= MAX_ENTRADAS {
            return Err(SIN_ESPACIO);
        }
        self.manijas.insert(manija, ruta);
        // La manija, sin cerrojo, sin banderas y reservado.
        let mut r = manija.to_le_bytes().to_vec();
        r.resize(16, 0);
        Ok(r)
    }

    fn escribir(&mut self, cuerpo: &[u8], sucesos: &mut Vec<Suceso>) -> Result<Vec<u8>, u32> {
        let ruta = self.manijas.get(&u32_en(cuerpo, 0)?).ok_or(MANIJA_INVALIDA)?;
        let desde = u64_en(cuerpo, 5)?;
        let largo = u32_en(cuerpo, 13)? as usize;
        let datos = largo.checked_add(25).and_then(|hasta| cuerpo.get(25..hasta)).ok_or(PROTOCOLO)?;
        let Some(Entrada::Archivo { numero, escrito, terminado: false }) = self.entradas.get_mut(ruta) else {
            return Err(SIN_ACCESO);
        };
        // Sin disco aquí, solo se puede seguir por donde iba.
        if desde != *escrito {
            return Err(SIN_SOPORTE);
        }
        *escrito += datos.len() as u64;
        if !datos.is_empty() {
            sucesos.push(Suceso::Trozo { archivo: *numero, datos: datos.to_vec() });
        }
        let mut r = (datos.len() as u32).to_le_bytes().to_vec();
        r.resize(12, 0);
        Ok(r)
    }

    fn cerrar(&mut self, cuerpo: &[u8], sucesos: &mut Vec<Suceso>) -> Result<Vec<u8>, u32> {
        let ruta = self.manijas.remove(&u32_en(cuerpo, 0)?).ok_or(MANIJA_INVALIDA)?;
        if !self.manijas.values().any(|r| *r == ruta)
            && let Some(Entrada::Archivo { numero, terminado, .. }) = self.entradas.get_mut(&ruta)
            && !*terminado
        {
            *terminado = true;
            sucesos.push(Suceso::Termina { archivo: *numero, completo: true });
        }
        Ok(alloc::vec![0; 8])
    }

    fn consultar(&mut self, cuerpo: &[u8]) -> Result<Vec<u8>, u32> {
        let ruta = self.nombre_en(cuerpo, 16)?;
        let mut r = match self.entradas.get(&ruta) {
            None if ruta.is_empty() => atributos(true, 0),
            Some(Entrada::Directorio) => atributos(true, 0),
            Some(Entrada::Archivo { escrito, .. }) => atributos(false, *escrito),
            None => return Err(NO_EXISTE),
        };
        // Reservado y el destino vacío de un enlace.
        r.resize(104 + 8 + 17, 0);
        Ok(r)
    }

    fn operar(&mut self, operacion: u32, cuerpo: &[u8], sucesos: &mut Vec<Suceso>) -> Result<Vec<u8>, u32> {
        match operacion {
            OP_CREAR_SESION => {
                let maximo = u32_en(cuerpo, 4).unwrap_or(MAX_PAQUETE).min(MAX_PAQUETE);
                let mut r = SESION.to_le_bytes().to_vec();
                for n in [ATENDIDAS.len() as u32, maximo, 0, VALE_EL_MAXIMO, 0] {
                    r.extend_from_slice(&n.to_le_bytes());
                }
                for op in ATENDIDAS {
                    r.extend_from_slice(&op.to_le_bytes());
                    r.extend_from_slice(&ADMITIDA.to_le_bytes());
                }
                Ok(r)
            }
            OP_CERRAR_SESION => Ok(alloc::vec![0; 8]),
            OP_ABRIR => self.abrir(cuerpo, sucesos),
            OP_ESCRIBIR => self.escribir(cuerpo, sucesos),
            OP_CERRAR => self.cerrar(cuerpo, sucesos),
            OP_ATRIBUTOS => self.consultar(cuerpo),
            // Fechas y permisos del anfitrión: el archivo es de quien recibe.
            OP_PONER_ATRIBUTOS => Ok(alloc::vec![0; 8]),
            OP_CREAR_DIRECTORIO => {
                let ruta = self.nombre_en(cuerpo, 20)?;
                if ruta.is_empty() || self.entradas.contains_key(&ruta) {
                    return Err(EXISTE);
                }
                if self.entradas.len() >= MAX_ENTRADAS {
                    return Err(SIN_ESPACIO);
                }
                self.entradas.insert(ruta, Entrada::Directorio);
                Ok(alloc::vec![0; 8])
            }
            OP_VOLUMEN => {
                let mut r = LIBRE.to_le_bytes().to_vec();
                r.extend_from_slice(&LIBRE.to_le_bytes());
                r.extend_from_slice(&0u64.to_le_bytes());
                Ok(r)
            }
            _ => Err(SIN_SOPORTE),
        }
    }

    /// Atiende un paquete del anfitrión y arma su respuesta.
    pub fn atender(&mut self, paquete: &[u8], sucesos: &mut Vec<Suceso>) -> Vec<u8> {
        let numero = u32_en(paquete, 0).unwrap_or(0);
        let operacion = u32_en(paquete, 4).unwrap_or(u32::MAX);
        if operacion != CABECERA_NUEVA {
            // Cabecera vieja: número y operación; se contesta número y estado.
            let resultado = self.operar(operacion, paquete.get(8..).unwrap_or_default(), sucesos);
            let (estado, cuerpo) = match resultado {
                Ok(c) => (BIEN, c),
                Err(e) => (e, Vec::new()),
            };
            let mut r = numero.to_le_bytes().to_vec();
            r.extend_from_slice(&estado.to_le_bytes());
            r.extend_from_slice(&cuerpo);
            return r;
        }
        let (pedido, operacion, sesion, resultado) = match leer_cabecera(paquete) {
            Ok((pedido, operacion, sesion, cuerpo)) => {
                (pedido, operacion, sesion, self.operar(operacion, cuerpo, sucesos))
            }
            Err(e) => (0, 0, 0, Err(e)),
        };
        let (estado, cuerpo) = match resultado {
            Ok(c) => (BIEN, c),
            Err(e) => (e, Vec::new()),
        };
        let sesion = if operacion == OP_CREAR_SESION { SESION } else { sesion };
        let total = (LARGO_CABECERA + cuerpo.len()) as u32;
        // Versión 1 y reservado; la marca de cabecera nueva y lo demás.
        let mut r = alloc::vec![1u8, 0, 0, 0];
        for n in [CABECERA_NUEVA, total, LARGO_CABECERA as u32, pedido, operacion, estado, ES_RESPUESTA, estado] {
            r.extend_from_slice(&n.to_le_bytes());
        }
        r.extend_from_slice(&sesion.to_le_bytes());
        r.extend_from_slice(&0u64.to_le_bytes());
        r.extend_from_slice(&cuerpo);
        r
    }
}
