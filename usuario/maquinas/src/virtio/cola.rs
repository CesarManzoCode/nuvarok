//! Las colas de virtio 1.2, divididas y empaquetadas, vistas desde el
//! aparato: sacar cadenas de descriptores, devolverlas usadas y decidir
//! cuándo avisar.
//!
//! Todo lo que está en la memoria del invitado puede cambiar en cualquier
//! momento y ser cualquier cosa: cada descriptor se copia una vez y se decide
//! sobre la copia; un índice fuera de rango, una cadena en círculo o más larga
//! que la cola, o una tabla indirecta mal formada son una `Falla`.

use alloc::format;
use alloc::vec::Vec;

use crate::interfaz::MemoriaInvitado;

use super::Falla;

const SIGUE: u16 = 1;
const ESCRIBE: u16 = 2;
const INDIRECTO: u16 = 4;
const DISPONIBLE: u16 = 1 << 7;
const USADO: u16 = 1 << 15;

/// Supresión de avisos de las colas empaquetadas.
const AVISOS_SI: u16 = 0;
const AVISOS_NO: u16 = 1;
const AVISOS_EN: u16 = 2;

/// Un trozo contiguo de memoria del invitado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tramo {
    pub direccion: u64,
    pub largo: u32,
}

/// Un búfer que el conductor puso en una cola: primero lo que el aparato lee y
/// después lo que escribe.
#[derive(Debug)]
pub struct Cadena {
    id: u16,
    /// Lugares que ocupa en el anillo empaquetado.
    ranuras: u16,
    pub lectura: Vec<Tramo>,
    pub escritura: Vec<Tramo>,
}

/// Recorre `tramos` desde el byte `desde` y llama con cada trozo (dirección,
/// posición en el búfer y largo). Devuelve cuántos bytes cubrió.
fn recorrer(
    tramos: &[Tramo],
    mut desde: u64,
    largo: usize,
    mut f: impl FnMut(u64, usize, usize) -> Result<(), Falla>,
) -> Result<usize, Falla> {
    let mut hecho = 0;
    for t in tramos {
        if hecho == largo {
            break;
        }
        if desde >= u64::from(t.largo) {
            desde -= u64::from(t.largo);
            continue;
        }
        let n = ((u64::from(t.largo) - desde) as usize).min(largo - hecho);
        let direccion = t
            .direccion
            .checked_add(desde)
            .ok_or_else(|| Falla::nueva(format!("un descriptor en {:#x} pasa del final del espacio de direcciones", t.direccion)))?;
        f(direccion, hecho, n)?;
        hecho += n;
        desde = 0;
    }
    Ok(hecho)
}

impl Cadena {
    pub fn largo_lectura(&self) -> u64 {
        self.lectura.iter().map(|t| u64::from(t.largo)).sum()
    }

    pub fn largo_escritura(&self) -> u64 {
        self.escritura.iter().map(|t| u64::from(t.largo)).sum()
    }

    /// Copia de la parte legible desde `desde`; devuelve cuánto había.
    pub fn leer(&self, memoria: &dyn MemoriaInvitado, desde: u64, destino: &mut [u8]) -> Result<usize, Falla> {
        recorrer(&self.lectura, desde, destino.len(), |dir, p, n| Ok(memoria.leer(dir, &mut destino[p..p + n])?))
    }

    /// Como `leer`, pero exige que estén todos los bytes pedidos.
    pub fn leer_exacto(&self, memoria: &dyn MemoriaInvitado, desde: u64, destino: &mut [u8]) -> Result<(), Falla> {
        let n = self.leer(memoria, desde, destino)?;
        if n != destino.len() {
            return Err(Falla::nueva(format!(
                "la petición trae {} bytes legibles y hacen falta {}",
                self.largo_lectura(),
                desde + destino.len() as u64
            )));
        }
        Ok(())
    }

    /// Escribe en la parte escribible desde `desde`; devuelve cuánto cupo.
    pub fn escribir(&self, memoria: &dyn MemoriaInvitado, desde: u64, origen: &[u8]) -> Result<usize, Falla> {
        recorrer(&self.escritura, desde, origen.len(), |dir, p, n| Ok(memoria.escribir(dir, &origen[p..p + n])?))
    }
}

#[derive(Debug)]
enum Formato {
    Dividida {
        ultimo_disponible: u16,
        usado: u16,
        /// Índice usado cuando se decidió el último aviso.
        avisado: u16,
    },
    Empaquetada {
        disponible: u16,
        vuelta_disponible: bool,
        usado: u16,
        vuelta_usado: bool,
        /// Lugares usados desde que se decidió el último aviso.
        sin_avisar: u16,
    },
}

/// Una cola activa.
#[derive(Debug)]
pub struct Cola {
    tamano: u16,
    descriptores: u64,
    /// Área del conductor: anillo disponible o su supresión de avisos.
    conductor: u64,
    /// Área del aparato: anillo usado o su supresión de avisos.
    aparato: u64,
    formato: Formato,
    indice_evento: bool,
    indirectos: bool,
    hay_usados: bool,
}

fn u16_de(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([b[p], b[p + 1]])
}

fn u32_de(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}

fn u64_de(b: &[u8], p: usize) -> u64 {
    u64::from(u32_de(b, p)) | u64::from(u32_de(b, p + 4)) << 32
}

/// Si el índice `evento` quedó entre el anterior y el nuevo (con vuelta).
fn cruza(evento: u16, nuevo: u16, anterior: u16) -> bool {
    nuevo.wrapping_sub(evento).wrapping_sub(1) < nuevo.wrapping_sub(anterior)
}

/// Junta los tramos de una cadena y comprueba el orden y el largo total.
struct Armado {
    lectura: Vec<Tramo>,
    escritura: Vec<Tramo>,
    total: u64,
}

impl Armado {
    fn poner(&mut self, direccion: u64, largo: u32, banderas: u16) -> Result<(), Falla> {
        self.total += u64::from(largo);
        if self.total > u64::from(u32::MAX) {
            return Err(Falla::nueva(format!("una cadena suma más de 4 GiB ({} bytes)", self.total)));
        }
        let tramo = Tramo { direccion, largo };
        if banderas & ESCRIBE != 0 {
            self.escritura.push(tramo);
        } else if self.escritura.is_empty() {
            self.lectura.push(tramo);
        } else {
            return Err(Falla::nueva("un descriptor legible viene después de uno escribible"));
        }
        Ok(())
    }

    fn cuenta(&self) -> usize {
        self.lectura.len() + self.escritura.len()
    }
}

impl Cola {
    /// Comprueba lo que configuró el conductor y crea la cola.
    pub fn nueva(
        memoria: &dyn MemoriaInvitado,
        tamano: u16,
        maximo: u16,
        areas: [u64; 3],
        empaquetada: bool,
        indice_evento: bool,
        indirectos: bool,
    ) -> Result<Cola, Falla> {
        if tamano == 0 || tamano > maximo || (!empaquetada && !tamano.is_power_of_two()) {
            return Err(Falla::nueva(format!("el tamaño de cola {} no vale (máximo {})", tamano, maximo)));
        }
        let [descriptores, conductor, aparato] = areas;
        let n = u64::from(tamano);
        let (alineacion, largos): ([u64; 3], [u64; 3]) = if empaquetada {
            ([16, 4, 4], [16 * n, 4, 4])
        } else {
            ([16, 2, 4], [16 * n, 6 + 2 * n, 6 + 8 * n])
        };
        for k in 0..3 {
            if areas[k] % alineacion[k] != 0 {
                return Err(Falla::nueva(format!("el área {} de la cola en {:#x} no está alineada a {}", k, areas[k], alineacion[k])));
            }
            let mut byte = [0u8; 1];
            let ultimo = areas[k]
                .checked_add(largos[k] - 1)
                .ok_or_else(|| Falla::nueva(format!("el área {} de la cola en {:#x} pasa del final", k, areas[k])))?;
            memoria.leer(areas[k], &mut byte)?;
            memoria.leer(ultimo, &mut byte)?;
        }
        let formato = if empaquetada {
            Formato::Empaquetada { disponible: 0, vuelta_disponible: true, usado: 0, vuelta_usado: true, sin_avisar: 0 }
        } else {
            Formato::Dividida { ultimo_disponible: 0, usado: 0, avisado: 0 }
        };
        Ok(Cola { tamano, descriptores, conductor, aparato, formato, indice_evento, indirectos, hay_usados: false })
    }

    pub fn tamano(&self) -> u16 {
        self.tamano
    }

    /// Si hay algún búfer disponible sin sacar.
    pub fn hay_pendientes(&self, memoria: &dyn MemoriaInvitado) -> Result<bool, Falla> {
        Ok(match self.formato {
            Formato::Dividida { ultimo_disponible, .. } => {
                memoria.leer_u16_adquirir(self.conductor + 2)? != ultimo_disponible
            }
            Formato::Empaquetada { disponible, vuelta_disponible, .. } => {
                let banderas = memoria.leer_u16_adquirir(self.descriptores + 16 * u64::from(disponible) + 14)?;
                esta_disponible(banderas, vuelta_disponible)
            }
        })
    }

    /// El siguiente búfer disponible.
    pub fn sacar(&mut self, memoria: &dyn MemoriaInvitado) -> Result<Option<Cadena>, Falla> {
        if !self.hay_pendientes(memoria)? {
            return Ok(None);
        }
        match self.formato {
            Formato::Dividida { .. } => self.sacar_dividida(memoria).map(Some),
            Formato::Empaquetada { .. } => self.sacar_empaquetada(memoria).map(Some),
        }
    }

    fn descriptor(memoria: &dyn MemoriaInvitado, tabla: u64, n: u16) -> Result<[u8; 16], Falla> {
        let mut d = [0u8; 16];
        let direccion = tabla
            .checked_add(16 * u64::from(n))
            .ok_or_else(|| Falla::nueva(format!("la tabla de descriptores en {:#x} pasa del final", tabla)))?;
        memoria.leer(direccion, &mut d)?;
        Ok(d)
    }

    /// Cuántas entradas tiene una tabla indirecta, si está bien formada.
    fn entradas_indirectas(&self, largo: u32, banderas: u16) -> Result<u16, Falla> {
        if !self.indirectos {
            return Err(Falla::nueva("un descriptor indirecto sin haber negociado los indirectos"));
        }
        if banderas & SIGUE != 0 {
            return Err(Falla::nueva("un descriptor indirecto que además sigue en otro"));
        }
        if largo == 0 || largo % 16 != 0 || largo / 16 > u32::from(self.tamano) {
            return Err(Falla::nueva(format!("una tabla indirecta de {} bytes en una cola de {}", largo, self.tamano)));
        }
        Ok((largo / 16) as u16)
    }

    fn sacar_dividida(&mut self, memoria: &dyn MemoriaInvitado) -> Result<Cadena, Falla> {
        let Formato::Dividida { ultimo_disponible, .. } = &self.formato else {
            return Err(Falla::nueva("la cola no es dividida"));
        };
        let ultimo = *ultimo_disponible;
        let indice = memoria.leer_u16_adquirir(self.conductor + 2)?;
        if indice.wrapping_sub(ultimo) > self.tamano {
            return Err(Falla::nueva(format!(
                "el índice disponible {} adelanta más que el tamaño de la cola ({}) al último visto {}",
                indice, self.tamano, ultimo
            )));
        }
        let mut b = [0u8; 2];
        memoria.leer(self.conductor + 4 + 2 * u64::from(ultimo % self.tamano), &mut b)?;
        let cabeza = u16::from_le_bytes(b);
        if cabeza >= self.tamano {
            return Err(Falla::nueva(format!("la cabeza de cadena {} está fuera de la cola de {}", cabeza, self.tamano)));
        }
        let mut armado = Armado { lectura: Vec::new(), escritura: Vec::new(), total: 0 };
        let (mut tabla, mut largo_tabla, mut n, mut indirecta) = (self.descriptores, self.tamano, cabeza, false);
        let mut vistos = 0u16;
        loop {
            vistos += 1;
            if vistos > largo_tabla || armado.cuenta() >= usize::from(self.tamano) {
                return Err(Falla::nueva(format!("la cadena que empieza en {} está en círculo o es más larga que la cola", cabeza)));
            }
            let d = Self::descriptor(memoria, tabla, n)?;
            let (direccion, largo, banderas, siguiente) = (u64_de(&d, 0), u32_de(&d, 8), u16_de(&d, 12), u16_de(&d, 14));
            if banderas & INDIRECTO != 0 {
                if indirecta {
                    return Err(Falla::nueva("una tabla indirecta dentro de otra"));
                }
                largo_tabla = self.entradas_indirectas(largo, banderas)?;
                (tabla, n, indirecta, vistos) = (direccion, 0, true, 0);
                continue;
            }
            armado.poner(direccion, largo, banderas)?;
            if banderas & SIGUE == 0 {
                break;
            }
            if siguiente >= largo_tabla {
                return Err(Falla::nueva(format!("el descriptor siguiente {} está fuera de su tabla de {}", siguiente, largo_tabla)));
            }
            n = siguiente;
        }
        if let Formato::Dividida { ultimo_disponible, .. } = &mut self.formato {
            *ultimo_disponible = ultimo.wrapping_add(1);
        }
        Ok(Cadena { id: cabeza, ranuras: 1, lectura: armado.lectura, escritura: armado.escritura })
    }

    fn sacar_empaquetada(&mut self, memoria: &dyn MemoriaInvitado) -> Result<Cadena, Falla> {
        let Formato::Empaquetada { disponible, .. } = &self.formato else {
            return Err(Falla::nueva("la cola no es empaquetada"));
        };
        let primero = *disponible;
        let mut armado = Armado { lectura: Vec::new(), escritura: Vec::new(), total: 0 };
        let mut n = primero;
        let mut ranuras = 0u16;
        let id = loop {
            ranuras += 1;
            if ranuras > self.tamano {
                return Err(Falla::nueva("una cadena empaquetada ocupa más que la cola"));
            }
            let d = Self::descriptor(memoria, self.descriptores, n)?;
            let (direccion, largo, id, banderas) = (u64_de(&d, 0), u32_de(&d, 8), u16_de(&d, 12), u16_de(&d, 14));
            if banderas & INDIRECTO != 0 {
                let entradas = self.entradas_indirectas(largo, banderas)?;
                if armado.cuenta() + usize::from(entradas) > usize::from(self.tamano) {
                    return Err(Falla::nueva("una cadena con indirectos es más larga que la cola"));
                }
                for k in 0..entradas {
                    let d = Self::descriptor(memoria, direccion, k)?;
                    let interior = u16_de(&d, 14);
                    if interior & INDIRECTO != 0 {
                        return Err(Falla::nueva("una tabla indirecta dentro de otra"));
                    }
                    armado.poner(u64_de(&d, 0), u32_de(&d, 8), interior)?;
                }
                break id;
            }
            armado.poner(direccion, largo, banderas)?;
            if banderas & SIGUE == 0 {
                break id;
            }
            n = if n + 1 == self.tamano { 0 } else { n + 1 };
        };
        let tamano = self.tamano;
        if let Formato::Empaquetada { disponible, vuelta_disponible, .. } = &mut self.formato {
            let nuevo = u32::from(primero) + u32::from(ranuras);
            if nuevo >= u32::from(tamano) {
                *disponible = (nuevo - u32::from(tamano)) as u16;
                *vuelta_disponible = !*vuelta_disponible;
            } else {
                *disponible = nuevo as u16;
            }
        }
        Ok(Cadena { id, ranuras, lectura: armado.lectura, escritura: armado.escritura })
    }

    /// Deshace un `sacar`: la cadena vuelve a estar disponible. Varias se
    /// devuelven en el orden inverso al que se sacaron.
    pub fn devolver(&mut self, cadena: Cadena) {
        let tamano = self.tamano;
        match &mut self.formato {
            Formato::Dividida { ultimo_disponible, .. } => *ultimo_disponible = ultimo_disponible.wrapping_sub(1),
            Formato::Empaquetada { disponible, vuelta_disponible, .. } => {
                if cadena.ranuras > *disponible {
                    *disponible = disponible.wrapping_add(tamano).wrapping_sub(cadena.ranuras);
                    *vuelta_disponible = !*vuelta_disponible;
                } else {
                    *disponible -= cadena.ranuras;
                }
            }
        }
    }

    /// Devuelve la cadena al conductor con `escritos` bytes escritos.
    pub fn completar(&mut self, memoria: &dyn MemoriaInvitado, cadena: Cadena, escritos: u32) -> Result<(), Falla> {
        let tamano = self.tamano;
        match &mut self.formato {
            Formato::Dividida { usado, .. } => {
                let mut elemento = [0u8; 8];
                elemento[0..4].copy_from_slice(&u32::from(cadena.id).to_le_bytes());
                elemento[4..8].copy_from_slice(&escritos.to_le_bytes());
                memoria.escribir(self.aparato + 4 + 8 * u64::from(*usado % tamano), &elemento)?;
                *usado = usado.wrapping_add(1);
                memoria.escribir_u16_liberar(self.aparato + 2, *usado)?;
            }
            Formato::Empaquetada { usado, vuelta_usado, sin_avisar, .. } => {
                let base = self.descriptores + 16 * u64::from(*usado);
                memoria.escribir(base + 8, &escritos.to_le_bytes())?;
                memoria.escribir(base + 12, &cadena.id.to_le_bytes())?;
                let mut banderas = if *vuelta_usado { DISPONIBLE | USADO } else { 0 };
                if !cadena.escritura.is_empty() {
                    banderas |= ESCRIBE;
                }
                memoria.escribir_u16_liberar(base + 14, banderas)?;
                let nuevo = u32::from(*usado) + u32::from(cadena.ranuras);
                if nuevo >= u32::from(tamano) {
                    *usado = (nuevo - u32::from(tamano)) as u16;
                    *vuelta_usado = !*vuelta_usado;
                } else {
                    *usado = nuevo as u16;
                }
                *sin_avisar = sin_avisar.saturating_add(cadena.ranuras);
            }
        }
        self.hay_usados = true;
        Ok(())
    }

    /// Le pide al conductor que no avise (mientras el aparato está vaciando la
    /// cola) o que vuelva a avisar. Después de volver a pedir avisos hay que
    /// mirar otra vez si llegó algo.
    pub fn silenciar(&mut self, memoria: &dyn MemoriaInvitado, silencio: bool) -> Result<(), Falla> {
        match self.formato {
            Formato::Dividida { ultimo_disponible, .. } => {
                if self.indice_evento {
                    if !silencio {
                        memoria.escribir_u16_liberar(self.aparato + 4 + 8 * u64::from(self.tamano), ultimo_disponible)?;
                    }
                } else {
                    memoria.escribir_u16_liberar(self.aparato, u16::from(silencio))?;
                }
            }
            Formato::Empaquetada { disponible, vuelta_disponible, .. } => {
                if silencio {
                    memoria.escribir_u16_liberar(self.aparato + 2, AVISOS_NO)?;
                } else if self.indice_evento {
                    let punto = disponible | u16::from(vuelta_disponible) << 15;
                    memoria.escribir_u16_liberar(self.aparato, punto)?;
                    memoria.escribir_u16_liberar(self.aparato + 2, AVISOS_EN)?;
                } else {
                    memoria.escribir_u16_liberar(self.aparato + 2, AVISOS_SI)?;
                }
            }
        }
        memoria.barrera();
        Ok(())
    }

    /// Para cuando los búferes que hay no alcanzan: pide un aviso con el
    /// próximo que se agregue. `true` si mientras tanto llegaron más.
    pub fn esperar_mas(&mut self, memoria: &dyn MemoriaInvitado) -> Result<bool, Falla> {
        match self.formato {
            Formato::Dividida { .. } => {
                let antes = memoria.leer_u16_adquirir(self.conductor + 2)?;
                if self.indice_evento {
                    memoria.escribir_u16_liberar(self.aparato + 4 + 8 * u64::from(self.tamano), antes)?;
                } else {
                    memoria.escribir_u16_liberar(self.aparato, 0)?;
                }
                memoria.barrera();
                Ok(memoria.leer_u16_adquirir(self.conductor + 2)? != antes)
            }
            Formato::Empaquetada { .. } => {
                memoria.escribir_u16_liberar(self.aparato + 2, AVISOS_SI)?;
                memoria.barrera();
                Ok(false)
            }
        }
    }

    /// Si hay que interrumpir al conductor por lo que se completó desde la
    /// última vez que se preguntó.
    pub fn debe_avisar(&mut self, memoria: &dyn MemoriaInvitado) -> Result<bool, Falla> {
        if !self.hay_usados {
            return Ok(false);
        }
        self.hay_usados = false;
        // El índice usado tiene que verse antes de leer la supresión.
        memoria.barrera();
        let tamano = self.tamano;
        match &mut self.formato {
            Formato::Dividida { usado, avisado, .. } => {
                let anterior = core::mem::replace(avisado, *usado);
                if self.indice_evento {
                    let evento = memoria.leer_u16_adquirir(self.conductor + 4 + 2 * u64::from(tamano))?;
                    Ok(cruza(evento, *usado, anterior))
                } else {
                    Ok(memoria.leer_u16_adquirir(self.conductor)? & 1 == 0)
                }
            }
            Formato::Empaquetada { usado, vuelta_usado, sin_avisar, .. } => {
                let agregados = core::mem::replace(sin_avisar, 0);
                let banderas = memoria.leer_u16_adquirir(self.conductor + 2)?;
                Ok(match banderas {
                    AVISOS_NO => false,
                    AVISOS_EN if self.indice_evento => {
                        let punto = memoria.leer_u16_adquirir(self.conductor)?;
                        let mut evento = punto & 0x7FFF;
                        if (punto >> 15 != 0) != *vuelta_usado {
                            evento = evento.wrapping_sub(tamano);
                        }
                        cruza(evento, *usado, usado.wrapping_sub(agregados))
                    }
                    _ => true,
                })
            }
        }
    }
}

fn esta_disponible(banderas: u16, vuelta: bool) -> bool {
    (banderas & DISPONIBLE != 0) == vuelta && (banderas & USADO != 0) != vuelta
}
