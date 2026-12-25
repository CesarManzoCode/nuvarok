//! Los aparatos del espacio de nombres vistos desde afuera: su lista con la
//! identificación completa, búsquedas por identificador, los recursos de
//! energía y `_DSM`.
//!
//! Todo se pide por ruta: un aparato puede aparecer o irse con `Load` y
//! `Unload`, y ningún nodo sale del intérprete.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use comun::aparatos_acpi::{InfoAparatoAcpi, MAX_COMPATIBLES, SIN_PADRE_ACPI, tiene};

use super::ayudantes::texto_id;
use super::espacio::IdNodo;
use super::interprete::Interprete;
use super::nombres::{NombreAml, Segmento};
use super::objetos::{DirPci, Objeto};
use super::{ErrorAml, Valor, con_interprete};

/// Objetos que se informan tal cual en `InfoAparatoAcpi::tiene`.
const CARACTERISTICAS: [(Segmento, u32); 14] = [
    (*b"_CRS", tiene::CRS),
    (*b"_PRS", tiene::PRS),
    (*b"_SRS", tiene::SRS),
    (*b"_DIS", tiene::DIS),
    (*b"_DEP", tiene::DEP),
    (*b"_DSD", tiene::DSD),
    (*b"_DSM", tiene::DSM),
    (*b"_PRW", tiene::PRW),
    (*b"_PS0", tiene::ENERGIA),
    (*b"_PS3", tiene::ENERGIA),
    (*b"_PR0", tiene::ENERGIA),
    (*b"_PR3", tiene::ENERGIA),
    (*b"_STA", tiene::STA),
    (*b"_WDG", tiene::WMI),
];

/// Copia `texto` a un arreglo relleno con ceros. `false` si no cabe.
fn copiar(destino: &mut [u8], texto: &str) -> bool {
    if texto.len() >= destino.len() {
        return false;
    }
    destino[..texto.len()].copy_from_slice(texto.as_bytes());
    true
}

/// Todos los `Device` del espacio de nombres, los padres antes que los hijos.
/// Un aparato cuyo `_STA` o identificador falla sale con lo que se pudo leer.
pub fn aparatos() -> Result<Vec<InfoAparatoAcpi>, ErrorAml> {
    con_interprete(|i| i.lista_aparatos())
}

/// Rutas de los aparatos presentes que funcionan con alguno de esos
/// identificadores en `_HID` o `_CID`, en el orden de definición.
pub fn aparatos_con_id(ids: &[&str]) -> Vec<String> {
    con_interprete(|i| {
        let nodos = i.nodos_aparato();
        let mut rutas = Vec::new();
        for id in nodos {
            if !i.tiene_id(id, ids).unwrap_or(false) {
                continue;
            }
            // Presente o, si no lo está, al menos funcional.
            if i.estado_aparato(id).unwrap_or(0) & 0x09 != 0 {
                rutas.push(i.espacio.ruta(id));
            }
        }
        Ok(rutas)
    })
    .unwrap_or_default()
}

/// La ruta canónica de `ruta` si es un aparato.
pub fn ruta_aparato(ruta: &str) -> Result<String, ErrorAml> {
    con_interprete(|i| {
        let id = i.buscar_texto(ruta)?;
        match i.espacio.objeto(id) {
            Some(Objeto::Dispositivo) => Ok(i.espacio.ruta(id)),
            Some(otro) => Err(fallo!(TipoInvalido, "{} es un {}, no un aparato", ruta, otro.tipo().nombre())),
            None => Err(fallo!(NoEncontrado, "no existe {}", ruta)),
        }
    })
}

/// La ruta absoluta de `nombre` buscado desde el aparato `desde` (con las
/// reglas de AML): el ResourceSource de un recurso, un elemento de `_DEP`.
pub fn resolver_desde(desde: &str, nombre: &str) -> Option<String> {
    con_interprete(|i| {
        let ambito = i.buscar_texto(desde)?;
        let nombre = NombreAml::desde_texto(nombre)?;
        let id = i
            .buscar(ambito, &nombre)
            .ok_or_else(|| fallo!(NoEncontrado, "no existe {}", nombre.texto()))?;
        Ok(i.espacio.ruta(id))
    })
    .ok()
}

/// SystemLevel y ResourceOrder de un `PowerResource`; `None` si no lo es.
pub fn recurso_energia(ruta: &str) -> Option<(u8, u16)> {
    con_interprete(|i| {
        let id = i.buscar_texto(ruta)?;
        Ok(match i.espacio.objeto(id) {
            Some(Objeto::RecursoEnergia { nivel, orden }) => Some((*nivel, *orden)),
            _ => None,
        })
    })
    .ok()
    .flatten()
}

/// Aparatos presentes que nombran ese recurso de energía en su `_PR0`: lo
/// necesitan encendido mientras trabajan.
pub fn usuarios_de_recurso(recurso: &str) -> Vec<String> {
    con_interprete(|i| {
        let nodos = i.nodos_aparato();
        let mut rutas = Vec::new();
        for id in nodos {
            let Ok(Some(Valor::Paquete(lista))) = i.valor_hijo(id, b"_PR0") else {
                continue;
            };
            let lo_usa = lista.iter().any(|v| matches!(v, Valor::Referencia(r) if r == recurso));
            if lo_usa && i.estado_aparato(id).unwrap_or(0) & 0x01 != 0 {
                rutas.push(i.espacio.ruta(id));
            }
        }
        Ok(rutas)
    })
    .unwrap_or_default()
}

/// `_DSM(uuid, revisión, función, argumento)`. `uuid` con los bytes en el
/// orden de `ToUUID`.
pub fn dsm(ruta: &str, uuid: &[u8; 16], revision: u64, funcion: u64, argumento: Valor) -> Result<Valor, ErrorAml> {
    let argumentos = [
        Valor::Bufer(uuid.to_vec()),
        Valor::Entero(revision),
        Valor::Entero(funcion),
        argumento,
    ];
    super::evaluar_valor_en(ruta, "_DSM", &argumentos, comun::aparatos_acpi::PLAZO_EVALUAR_NS)
}

/// Las funciones que un `_DSM` ofrece para ese UUID (bit n = función n);
/// 0 si no lo conoce o no hay `_DSM`.
pub fn funciones_dsm(ruta: &str, uuid: &[u8; 16], revision: u64) -> u32 {
    if !super::existe_en(ruta, "_DSM") {
        return 0;
    }
    let mascara = match dsm(ruta, uuid, revision, 0, Valor::Paquete(Vec::new())) {
        Ok(Valor::Bufer(b)) => b.iter().take(4).rev().fold(0u32, |a, &x| (a << 8) | u32::from(x)),
        Ok(Valor::Entero(v)) => v as u32,
        _ => 0,
    };
    // El bit 0 dice que hay alguna función además de la 0.
    if mascara & 1 != 0 { mascara } else { 0 }
}

/// El paquete `_LPI` del procesador con ese UID, si tiene.
pub fn lpi(uid: u32) -> Option<Valor> {
    con_interprete(|i| {
        let Some(cpu) = i.procesador(uid) else {
            return Ok(None);
        };
        i.valor_hijo(cpu, b"_LPI")
    })
    .ok()
    .flatten()
}

impl Interprete {
    fn nodos_aparato(&self) -> Vec<IdNodo> {
        self.espacio
            .preorden()
            .into_iter()
            .filter(|&id| matches!(self.espacio.objeto(id), Some(Objeto::Dispositivo)))
            .collect()
    }

    fn lista_aparatos(&mut self) -> Result<Vec<InfoAparatoAcpi>, ErrorAml> {
        let nodos = self.nodos_aparato();
        let mut lista: Vec<InfoAparatoAcpi> = Vec::new();
        lista
            .try_reserve_exact(nodos.len())
            .map_err(|_| fallo!(SinMemoria, "no hay memoria para la lista de {} aparatos", nodos.len()))?;
        let mut indices: BTreeMap<IdNodo, u32> = BTreeMap::new();
        // Segmento y número del bus PCI que hay debajo de cada puente.
        let mut buses: BTreeMap<IdNodo, (u16, u8)> = BTreeMap::new();
        for id in nodos {
            let mut info = InfoAparatoAcpi::VACIA;
            let ruta = self.espacio.ruta(id);
            if !copiar(&mut info.ruta, &ruta) {
                crate::aviso!("AML: la ruta {} es demasiado larga para informarla", ruta);
                continue;
            }
            let mut padre = self.espacio.padre(id);
            while let Some(p) = padre {
                if let Some(&indice) = indices.get(&p) {
                    info.padre = indice;
                    break;
                }
                padre = self.espacio.padre(p);
            }
            if info.padre == SIN_PADRE_ACPI {
                padre = None;
            }
            self.identificar(id, &ruta, &mut info);
            self.ubicar_en_pci(id, padre, &mut info, &mut buses);
            indices.insert(id, lista.len() as u32);
            lista.push(info);
        }
        Ok(lista)
    }

    /// `_STA`, `_HID`, `_CID`, `_UID`, `_ADR` y los objetos que tiene.
    fn identificar(&mut self, id: IdNodo, ruta: &str, info: &mut InfoAparatoAcpi) {
        for (nombre, bit) in &CARACTERISTICAS {
            if self.hijo(id, nombre).is_some() {
                info.tiene |= bit;
            }
        }
        info.estado = match self.estado_aparato(id) {
            Ok(e) => e as u32,
            Err(e) => {
                crate::aviso!("AML: _STA de {} falló: {}", ruta, e);
                0
            }
        };
        let mut leer = |nombre: &Segmento| match self.valor_hijo(id, nombre) {
            Ok(v) => v,
            Err(e) => {
                crate::aviso!("AML: un identificador de {} falló: {}", ruta, e);
                None
            }
        };
        if let Some(hid) = leer(b"_HID").as_ref().and_then(texto_id)
            && copiar(&mut info.hid, &hid)
        {
            info.tiene |= tiene::HID;
        }
        let compatibles: Vec<String> = match leer(b"_CID") {
            Some(Valor::Paquete(p)) => p.iter().filter_map(texto_id).collect(),
            Some(otro) => texto_id(&otro).into_iter().collect(),
            None => Vec::new(),
        };
        for c in &compatibles {
            let n = info.cantidad_compatibles as usize;
            if n < MAX_COMPATIBLES && copiar(&mut info.compatibles[n], c) {
                info.cantidad_compatibles += 1;
                info.tiene |= tiene::CID;
            } else {
                info.tiene |= tiene::CID_CORTADO;
            }
        }
        let uid = match leer(b"_UID") {
            Some(Valor::Entero(v)) => Some(v.to_string()),
            Some(Valor::Cadena(s)) => Some(s),
            _ => None,
        };
        if uid.is_some_and(|u| copiar(&mut info.uid, &u)) {
            info.tiene |= tiene::UID;
        }
        if let Some(Valor::Entero(adr)) = leer(b"_ADR") {
            info.direccion = adr;
            info.tiene |= tiene::ADR;
        }
    }

    /// Qué función PCI describe el aparato, y el bus que hay debajo si es un
    /// puente. `padre` es el aparato que lo contiene.
    fn ubicar_en_pci(
        &mut self,
        id: IdNodo,
        padre: Option<IdNodo>,
        info: &mut InfoAparatoAcpi,
        buses: &mut BTreeMap<IdNodo, (u16, u8)>,
    ) {
        if info.estado & 0x01 != 0 && self.es_puente_raiz(id).unwrap_or(false) {
            let segmento = self.entero_hijo(id, b"_SEG").ok().flatten().unwrap_or(0) as u16;
            if let Ok(bus) = self.bus_base(id) {
                buses.insert(id, (segmento, bus));
            }
            return;
        }
        let Some(&(segmento, bus)) = padre.and_then(|p| buses.get(&p)) else {
            return;
        };
        if info.tiene & tiene::ADR == 0 || info.direccion >> 32 != 0 || info.direccion & 0xFFFF > 7 {
            return;
        }
        let dir = DirPci {
            segmento,
            bus,
            dispositivo: ((info.direccion >> 16) & 0x1F) as u8,
            funcion: (info.direccion & 0x07) as u8,
        };
        if !matches!(self.leer_config(dir, 0x00, 2), Ok(f) if f != 0xFFFF) {
            return;
        }
        info.tiene |= tiene::PCI;
        info.funcion_pci = (u64::from(segmento) << 16)
            | (u64::from(bus) << 8)
            | (u64::from(dir.dispositivo) << 3)
            | u64::from(dir.funcion);
        let cabecera = self.leer_config(dir, 0x0E, 1).unwrap_or(0) & 0x7F;
        if (cabecera == 1 || cabecera == 2)
            && let Ok(secundario) = self.leer_config(dir, 0x19, 1)
            && secundario as u8 > bus
        {
            buses.insert(id, (segmento, secundario as u8));
        }
    }
}
