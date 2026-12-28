//! Lo que puede emitir el chip en cada canal: las tablas del país que trae el
//! firmware (CLC, en una región que no se descarga) y el tope de cada tasa en
//! cada canal, que sale de la región que da el servicio.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::Banda;
use mediatek_wifi::bytes::{self, Escritor};
use mediatek_wifi::mcu::{self, Orden};
use mediatek_wifi::{aire, registros::Bus};

use crate::bus::Transporte;
use crate::chip::Chip;
use crate::ordenes::id;

/// La tabla con las reglas del país para el regulador: no se manda.
const TABLA_DE_REGULADOR: u8 = 3;
/// La de qué países dan 802.11be: tampoco se manda.
const TABLA_DE_802_11BE: u8 = 2;
/// La región del firmware que las lleva.
const REGION_CLC: u8 = 2;
/// La cabecera de una tabla.
const CABECERA: usize = 16;
/// Entornos de la regla: cualquiera o interior.
const ENTORNO_CUALQUIERA: u8 = 0;
const ENTORNO_INTERIOR: u8 = 1;
/// Valores de tasa de cada canal: connac2 (CCK, OFDM, HT, VHT, HE) y connac3
/// (además los duplicados y EHT).
const TASAS_CONNAC2: usize = 161;
const TASAS_CONNAC3: usize = 449;

/// Las tablas CLC del firmware que sirven para esta placa (`encapsulado`: los
/// dos bits bajos de su tipo), una por índice.
pub fn tablas_de(imagen: &[u8], encapsulado: u8, siete: bool) -> Vec<Vec<u8>> {
    let mut tablas: Vec<Vec<u8>> = Vec::new();
    let Some(mut resto) = mcu::region_sin_descarga(imagen, REGION_CLC) else { return tablas };
    while let Some(largo) = bytes::le32(resto, 0).map(|l| l as usize) {
        let Some(tabla) = resto.get(..largo).filter(|t| t.len() >= CABECERA) else { break };
        resto = &resto[largo..];
        let (Some(indice), Some(tipo)) = (bytes::byte(tabla, 4), bytes::byte(tabla, 7)) else { break };
        // En connac2 solo la primera depende del encapsulado.
        if (siete || indice == 0) && tipo & 3 != encapsulado {
            continue;
        }
        if !tablas.iter().any(|t| bytes::byte(t, 4) == Some(indice)) {
            tablas.push(tabla.to_vec());
        }
    }
    tablas
}

/// Una regla de una tabla: país, tipo y sus datos.
struct Regla<'a> {
    pais: [u8; 2],
    tipo: [u8; 2],
    datos: &'a [u8],
}

/// Las reglas de una tabla de connac2: seguidas, cada una con su largo.
fn reglas_connac2(tabla: &[u8]) -> Vec<Regla<'_>> {
    let mut reglas = Vec::new();
    let mut resto = tabla.get(CABECERA..).unwrap_or(&[]);
    while resto.len() > 16 {
        let (Some(a), Some(largo)) = (resto.get(..4), bytes::le16(resto, 4)) else { break };
        let fin = 6 + usize::from(largo);
        let Some(datos) = resto.get(6..fin) else { break };
        reglas.push(Regla { pais: [a[0], a[1]], tipo: [a[2], a[3]], datos });
        resto = &resto[fin..];
    }
    reglas
}

/// Las de connac3: una lista de reglas que apuntan a los segmentos de datos.
fn reglas_connac3(tabla: &[u8]) -> Vec<Regla<'_>> {
    let mut reglas = Vec::new();
    let datos = tabla.get(CABECERA..).unwrap_or(&[]);
    let segmentos = usize::from(bytes::byte(tabla, 8).unwrap_or(0));
    // Las reglas llegan hasta donde empiezan los datos del primer segmento.
    let fin = bytes::le32(datos, 4).unwrap_or(0) as usize;
    let mut o = segmentos * 16;
    while o + 8 <= fin {
        let Some(r) = datos.get(o..o + 8) else { break };
        o += 8;
        let Some(s) = usize::from(r[4]).checked_sub(1).filter(|s| *s < segmentos).map(|s| s * 16) else { continue };
        let (Some(desde), Some(largo)) = (bytes::le32(datos, s + 4), bytes::le32(datos, s + 8)) else { continue };
        let Some(trozo) = datos.get(desde as usize..).and_then(|d| d.get(..largo as usize)) else { continue };
        reglas.push(Regla { pais: [r[0], r[1]], tipo: [r[2], r[3]], datos: trozo });
    }
    reglas
}

/// Los canales de las tablas de potencia de una banda, centros incluidos.
fn numeros(banda: Banda) -> Vec<u8> {
    match banda {
        Banda::G2 => (1..=14).collect(),
        Banda::G5 => (36..=64).step_by(2).chain((100..=144).step_by(2).filter(|n| *n != 130)).chain((149..=161).step_by(2)).chain((165..=177).step_by(4)).collect(),
        Banda::G6 => (1..=233).step_by(2).filter(|n| n % 32 != 31 && *n != 231).collect(),
    }
}

impl<T: Transporte> Chip<T> {
    /// Un byte de la memoria de fábrica.
    fn byte_de_fabrica(&mut self, direccion: u32) -> Result<Option<u8>, Fallo> {
        let bloque = direccion & !15;
        let posicion = (direccion & 15) as usize;
        let (orden, cuerpo, dato, generacion) = if self.siete {
            let mut e = Escritor::nuevo();
            e.ceros(4).le16(1).le16(28).le32(bloque).le32(0).ceros(16);
            (Orden::UniConsulta(0x2d), e.fin(), 48, mcu::Generacion::Connac3)
        } else {
            let mut e = Escritor::nuevo();
            e.le32(bloque).le32(0).ceros(16);
            (Orden::ExtConsulta(0x01), e.fin(), 8, mcu::Generacion::Connac2)
        };
        let r = self.mcu.pedir(&mut self.t, orden, &cuerpo, mcu::PLAZO)?;
        let r = r.get(generacion.cabecera_evento()..).unwrap_or(&[]);
        // En connac2 la palabra anterior a los datos dice si el bloque vale.
        if !self.siete && bytes::le32(r, 4).is_none_or(|v| v == 0) {
            return Ok(None);
        }
        Ok(bytes::byte(r, dato + posicion))
    }

    /// Guarda del firmware las tablas del país. El encapsulado lo dice la
    /// memoria de fábrica, que solo se lee por PCIe.
    pub fn cargar_clc(&mut self, imagen: &[u8]) -> Result<(), Fallo> {
        let encapsulado = if self.t.bus() == "PCIe" { self.byte_de_fabrica(0xa71)?.unwrap_or(0) & 3 } else { 0 };
        self.clc = tablas_de(imagen, encapsulado, self.siete);
        if self.clc.is_empty() {
            self.diario.avisar("el firmware no trae tablas de potencia por país (CLC): valen solo los topes por tasa");
        }
        Ok(())
    }

    /// Manda las tablas CLC del país; sin reglas para él, las del mundo.
    pub fn mandar_clc(&mut self, pais: [u8; 2]) -> Result<(), Fallo> {
        let tablas = core::mem::take(&mut self.clc);
        let resultado = tablas.iter().try_for_each(|t| self.mandar_tabla(t, pais));
        self.clc = tablas;
        resultado
    }

    fn mandar_tabla(&mut self, tabla: &[u8], pais: [u8; 2]) -> Result<(), Fallo> {
        let (Some(indice), Some(version)) = (bytes::byte(tabla, 4), bytes::byte(tabla, 5)) else { return Ok(()) };
        if indice == TABLA_DE_REGULADOR || (self.siete && indice == TABLA_DE_802_11BE) {
            return Ok(());
        }
        let reglas = if self.siete { reglas_connac3(tabla) } else { reglas_connac2(tabla) };
        let (buscado, entorno) = if reglas.iter().any(|r| r.pais == pais) { (pais, ENTORNO_CUALQUIERA) } else { (*b"00", ENTORNO_INTERIOR) };
        for r in reglas.iter().filter(|r| r.pais == buscado) {
            let largo = r.datos.len() as u16;
            let mut e = Escritor::nuevo();
            if self.siete {
                e.ceros(4).le16(3).le16(80u16.saturating_add(largo)).u8(version).u8(0).le16(largo);
                e.u8(indice).u8(entorno).u8(0).u8(0).bytes(&r.pais).bytes(&r.tipo).ceros(64).bytes(r.datos);
                self.uni(0x2c, &e.fin()).map_err(|f| f.en("mandar la tabla del país"))?;
            } else {
                // Sin ACPI: ni banderas ni límites propios del equipo (0xff).
                e.u8(1).u8(0).le16(76u16.saturating_add(largo)).u8(indice).u8(entorno).u8(0).u8(0);
                e.bytes(&r.pais).bytes(&r.tipo).u8(0).u8(0xff).ceros(62).bytes(r.datos);
                self.ce(id::CE_TABLA_DEL_PAIS, &e.fin()).map_err(|f| f.en("mandar la tabla del país"))?;
            }
        }
        Ok(())
    }

    /// El tope de cada tasa en cada canal, en medios dBm por cadena.
    pub fn mandar_potencias(&mut self, pais: [u8; 2]) -> Result<(), Fallo> {
        let bandas: Vec<Banda> =
            [(self.g2, Banda::G2), (self.g5, Banda::G5), (self.g6, Banda::G6)].iter().filter(|(hay, _)| *hay).map(|(_, b)| *b).collect();
        let tasas = if self.siete { TASAS_CONNAC3 } else { TASAS_CONNAC2 };
        let por_vez = if self.siete { 3 } else { 8 };
        let ultima = bandas.last().copied();
        for banda in bandas {
            let lista = numeros(banda);
            let codigo = match banda {
                Banda::G2 => 1u8,
                Banda::G5 => 2,
                Banda::G6 => 3,
            };
            // connac2 marca el fin del último canal de todos; connac3, el de cada banda.
            let fin = if self.siete || Some(banda) == ultima { lista.last().copied() } else { None };
            for tanda in lista.chunks(por_vez) {
                let es_el_ultimo = tanda.last().copied() == fin;
                let mut e = Escritor::nuevo();
                if self.siete {
                    let largo = 48 + tanda.len() * (tasas + 1);
                    e.ceros(4).le16(1).le16(largo as u16).u8(0).u8(0).le16(0);
                } else {
                    e.u8(0).u8(0).le16(0);
                }
                e.u8(tanda.len() as u8).u8(codigo).u8(u8::from(es_el_ultimo)).u8(0);
                e.bytes(&pais).le16(0).ceros(32);
                for &n in tanda {
                    let tope = aire::por_cadena(aire::tope_de_numero(self.region.as_ref(), banda, n), self.flujos);
                    e.u8(n).bytes(&alloc::vec![tope as u8; tasas]);
                }
                if self.siete {
                    self.uni(0x2c, &e.fin()).map_err(|f| f.en("mandar los topes de potencia"))?;
                } else {
                    self.ce(id::CE_POTENCIA_POR_TASA, &e.fin()).map_err(|f| f.en("mandar los topes de potencia"))?;
                    // Sin respuesta: se le da tiempo a vaciar la memoria de paquetes.
                    controlador::espera::pausa_ms(2);
                    if self.t.ausente() {
                        return Err(Fallo::ausente("el chip"));
                    }
                }
            }
        }
        Ok(())
    }
}
