//! Lo que el resto del núcleo le pide al firmware a través del intérprete:
//! estados de reposo (`_Sx`, `_PTS`, `_WAK`), modo de interrupciones (`_PIC`),
//! rutas de interrupciones PCI (`_PRT`), estados C (`_CST`), CPPC (`_CPC`),
//! puentes raíz PCI y el pedido de control de PCI Express (`_OSC`).
//!
//! Cada función toma el intérprete solo mientras evalúa y registra sus
//! errores; lo que no se pudo obtener vuelve vacío (`None`, lista vacía).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::espacio::IdNodo;
use super::interprete::Interprete;
use super::objetos::{Dato, DirPci, Objeto};
use super::recursos::{self, Recurso};
use super::valor::Valor;
use super::{ErrorAml, con_interprete};
use crate::acpi::fadt::DireccionGenerica;

/// `_HID`/`_CID` de un puente raíz PCI (PCI y PCI Express).
const IDS_PUENTE_RAIZ: [&str; 2] = ["PNP0A03", "PNP0A08"];
/// `_HID` de un procesador declarado como `Device`.
const ID_PROCESADOR: &str = "ACPI0007";
/// Último estado de reposo (`\_S5_`, apagado).
const MAX_ESTADO_REPOSO: u8 = 5;

/// Una ruta de interrupción de un aparato PCI (una entrada de `_PRT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RutaPci {
    /// Número de dispositivo en el bus (0–31); vale para todas sus funciones.
    pub dispositivo: u8,
    /// Pin: 0 = INTA, 1 = INTB, 2 = INTC, 3 = INTD.
    pub pin: u8,
    /// Interrupción global del sistema. Si la entrada pasa por un aparato de
    /// enlace con un descriptor IRQ (no Extended Interrupt), es el número de
    /// IRQ ISA tal como lo da su `_CRS`, sin aplicar las sobrescrituras de la MADT.
    pub gsi: u32,
}

/// Un estado C de un procesador (un elemento de `_CST`).
#[derive(Clone, Debug)]
pub struct EstadoC {
    /// Registro con que se entra al estado: puertos (leerlo entra al estado)
    /// o FFixedHW (espacio 0x7F, MWAIT con la pista en `direccion`).
    pub registro: DireccionGenerica,
    /// Tipo: 1 = C1, 2 = C2, 3 = C3.
    pub tipo: u8,
    /// Latencia de salida en el peor caso, en µs.
    pub latencia_us: u32,
    /// Consumo medio en el estado, en mW.
    pub potencia_mw: u32,
}

/// Una entrada de `_CPC`: un valor fijo, un registro, o nada.
#[derive(Clone, Debug)]
pub enum EntradaCpc {
    Entero(u64),
    Registro(DireccionGenerica),
    /// El firmware no la declara (registro nulo o paquete más corto).
    Ausente,
}

/// Control de rendimiento colaborativo del procesador (`_CPC`, ACPI 6.x, 8.4.6.1).
/// Cada campo es la entrada del mismo nombre de la especificación, de la 2 a la 22.
#[derive(Clone, Debug)]
pub struct Cpc {
    pub revision: u8,
    pub rendimiento_maximo: EntradaCpc,
    pub rendimiento_nominal: EntradaCpc,
    pub rendimiento_minimo_no_lineal: EntradaCpc,
    pub rendimiento_minimo: EntradaCpc,
    pub rendimiento_garantizado: EntradaCpc,
    pub rendimiento_deseado: EntradaCpc,
    pub minimo: EntradaCpc,
    pub maximo: EntradaCpc,
    pub tolerancia_reduccion: EntradaCpc,
    pub ventana_tiempo: EntradaCpc,
    pub vuelta_contador: EntradaCpc,
    pub contador_referencia: EntradaCpc,
    pub contador_entregado: EntradaCpc,
    pub rendimiento_limitado: EntradaCpc,
    pub habilitar: EntradaCpc,
    pub seleccion_autonoma: EntradaCpc,
    pub ventana_actividad: EntradaCpc,
    pub preferencia_energia: EntradaCpc,
    pub rendimiento_referencia: EntradaCpc,
    pub frecuencia_minima: EntradaCpc,
    pub frecuencia_nominal: EntradaCpc,
}

// --- Funciones públicas ---------------------------------------------------------------

/// `(SLP_TYPa, SLP_TYPb)` del estado de reposo `n` (0–5), de `\_Sn_`.
/// `None` si el firmware no lo declara (o si su valor no sirve, con aviso).
pub fn estado_reposo(n: u8) -> Option<(u8, u8)> {
    if n > MAX_ESTADO_REPOSO {
        return None;
    }
    let ruta = format!("\\_S{}_", n);
    let valor = match con_interprete(|i| i.evaluar_si_existe(&ruta, Vec::new())) {
        Ok(Some(v)) => v,
        Ok(None) => return None,
        Err(e) => {
            crate::error!("AML: no se pudo leer {}: {}", ruta, e);
            return None;
        }
    };
    let enteros: Vec<u64> = match &valor {
        Valor::Paquete(p) => p.iter().map_while(Valor::como_entero).collect(),
        _ => Vec::new(),
    };
    match enteros.as_slice() {
        [a, b, ..] => Some(((a & 0xFF) as u8, (b & 0xFF) as u8)),
        // Forma vieja: los dos valores juntos en un solo entero.
        [juntos] => Some(((juntos & 0xFF) as u8, ((juntos >> 8) & 0xFF) as u8)),
        [] => {
            crate::aviso!("AML: {} no es un paquete de enteros ({}); se ignora", ruta, valor);
            None
        }
    }
}

/// Ejecuta `\_PTS(n)` antes de entrar al estado de reposo `n`. Si no existe, no hace nada.
pub fn preparar_reposo(n: u8) -> Result<(), ErrorAml> {
    llamar_si_existe("\\_PTS", u64::from(n)).map(|_| ())
}

/// Ejecuta `\_WAK(n)` al volver del estado de reposo `n`. Si no existe, no hace nada.
pub fn al_despertar(n: u8) -> Result<(), ErrorAml> {
    let resultado = llamar_si_existe("\\_WAK", u64::from(n))?;
    // _WAK devuelve (estado, estado de energía); estado distinto de 0 es un aviso del firmware.
    if let Some(Valor::Paquete(p)) = resultado {
        if let Some(estado) = p.first().and_then(Valor::como_entero) {
            if estado != 0 {
                crate::aviso!("AML: \\_WAK({}) informa el estado {:#x}", n, estado);
            }
        }
    }
    Ok(())
}

/// Le dice al firmware que las interrupciones van por el IOAPIC: `\_PIC(1)`.
/// Si no existe, no hace nada. Debe llamarse antes de leer `_PRT`.
pub fn modo_interrupciones_apic() -> Result<(), ErrorAml> {
    llamar_si_existe("\\_PIC", 1).map(|_| ())
}

/// Rutas de interrupciones del bus PCI `segmento:bus`, del `_PRT` del aparato
/// que lo representa (el puente raíz o el puente PCI cuyo bus secundario es
/// ese). Las entradas que pasan por un aparato de enlace se resuelven con el
/// `_CRS` del enlace.
pub fn rutas_pci(segmento: u16, bus: u8) -> Vec<RutaPci> {
    match con_interprete(|i| i.rutas_de_bus(segmento, bus)) {
        Ok(rutas) => rutas,
        Err(e) => {
            crate::error!("AML: no se pudo leer el _PRT del bus {:04x}:{:02x}: {}", segmento, bus, e);
            Vec::new()
        }
    }
}

/// Estados C del procesador con UID `cpu_uid` (el de la MADT), de su `_CST`.
pub fn estados_c(cpu_uid: u32) -> Vec<EstadoC> {
    match con_interprete(|i| i.estados_c(cpu_uid)) {
        Ok(estados) => estados,
        Err(e) => {
            crate::error!("AML: no se pudo leer el _CST del procesador {}: {}", cpu_uid, e);
            Vec::new()
        }
    }
}

/// Ruta del objeto del procesador con UID `cpu_uid`.
pub fn ruta_de_procesador(cpu_uid: u32) -> Option<String> {
    con_interprete(|i| Ok(i.procesador(cpu_uid).map(|id| i.espacio.ruta(id)))).ok().flatten()
}

/// CPPC del procesador con UID `cpu_uid`, de su `_CPC`.
pub fn cppc(cpu_uid: u32) -> Option<Cpc> {
    match con_interprete(|i| i.cppc(cpu_uid)) {
        Ok(cpc) => cpc,
        Err(e) => {
            crate::error!("AML: no se pudo leer el _CPC del procesador {}: {}", cpu_uid, e);
            None
        }
    }
}

/// Un puente raíz PCI del espacio de nombres (PNP0A03 o PNP0A08).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PuenteRaiz {
    /// Ruta absoluta del aparato.
    pub ruta: String,
    /// `_SEG` (0 si no tiene) y primer bus (`_BBN`, o el de su `_CRS`, o 0).
    pub segmento: u16,
    pub bus: u8,
}

/// Los puentes raíz PCI del espacio de nombres, en orden.
pub fn puentes_raiz() -> Vec<PuenteRaiz> {
    match con_interprete(|i| i.puentes_raiz()) {
        Ok(lista) => lista,
        Err(e) => {
            crate::error!("AML: no se pudieron listar los puentes raíz PCI: {}", e);
            Vec::new()
        }
    }
}

/// UUID del `_OSC` de PCI/PCI Express (33DB4D5B-1FF7-401C-9657-7441C03DD766),
/// en el orden de bytes de ACPI (`ToUUID`).
const UUID_OSC_PCI: [u8; 16] = [
    0x5B, 0x4D, 0xDB, 0x33, 0xF7, 0x1F, 0x1C, 0x40, 0x96, 0x57, 0x74, 0x41, 0xC0, 0x3D, 0xD7, 0x66,
];

/// Resultado de pedir control por `_OSC`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlOsc {
    /// El puente no tiene `_OSC`: el firmware no cede nada.
    SinOsc,
    /// El firmware devolvió un error en la primera palabra (bits 1 a 3).
    Rechazado(u32),
    /// Lo que el firmware concedió (puede ser menos que lo pedido).
    Concedido(u32),
}

/// Pide al firmware, por el `_OSC` de PCI del puente raíz `ruta`, el control
/// `control` declarando que el sistema admite `soporte` (especificación de
/// firmware PCI 3.3, 4.5). Primero consulta (bit 0 de la primera palabra);
/// solo si la consulta concede todo lo pedido hace el pedido real. Devuelve
/// lo concedido.
pub fn osc_pcie(ruta: &str, soporte: u32, control: u32) -> Result<ControlOsc, ErrorAml> {
    let metodo = format!("{}._OSC", ruta);
    if !super::existe(&metodo) {
        return Ok(ControlOsc::SinOsc);
    }
    let llamar = |consulta: bool, control: u32| -> Result<(u32, u32), ErrorAml> {
        let mut capacidades = Vec::with_capacity(12);
        capacidades.extend_from_slice(&u32::from(consulta).to_le_bytes());
        capacidades.extend_from_slice(&soporte.to_le_bytes());
        capacidades.extend_from_slice(&control.to_le_bytes());
        let argumentos = [
            Valor::Bufer(UUID_OSC_PCI.to_vec()),
            Valor::Entero(1),
            Valor::Entero(3),
            Valor::Bufer(capacidades),
        ];
        let resultado = super::evaluar(&metodo, &argumentos)?;
        let b = resultado
            .como_bufer()
            .filter(|b| b.len() >= 12)
            .ok_or_else(|| fallo!(TipoInvalido, "{} no devolvió un búfer de 3 palabras", metodo))?;
        let palabra = |i: usize| u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
        Ok((palabra(0), palabra(2)))
    };
    // Bit 1 falla del _OSC, bit 2 UUID desconocido, bit 3 revisión desconocida
    // (bit 4 en algunas versiones: capacidades enmascaradas, que no es error).
    const ERRORES: u32 = 0b1110;
    let (estado, concedido) = llamar(true, control)?;
    if estado & ERRORES != 0 {
        return Ok(ControlOsc::Rechazado(estado));
    }
    if concedido & control != control {
        return Ok(ControlOsc::Concedido(concedido & control));
    }
    let (estado, concedido) = llamar(false, control)?;
    if estado & ERRORES != 0 {
        return Ok(ControlOsc::Rechazado(estado));
    }
    Ok(ControlOsc::Concedido(concedido))
}

fn llamar_si_existe(ruta: &str, argumento: u64) -> Result<Option<Valor>, ErrorAml> {
    let resultado = con_interprete(|i| i.evaluar_si_existe(ruta, alloc::vec![Dato::Entero(argumento)]));
    if let Err(e) = &resultado {
        crate::error!("AML: {}({}) falló: {}", ruta, argumento, e);
    }
    resultado
}

// --- Identificadores ------------------------------------------------------------------

/// Texto de un identificador EISA comprimido (`EISAID("PNP0A03")`).
fn texto_eisa(valor: u64) -> String {
    let v = (valor as u32).swap_bytes();
    let letra = |corrimiento: u32| char::from(b'@' + ((v >> corrimiento) & 0x1F) as u8);
    format!("{}{}{}{:04X}", letra(26), letra(21), letra(16), v & 0xFFFF)
}

/// Texto de un `_HID` o de un elemento de `_CID`.
pub(super) fn texto_id(valor: &Valor) -> Option<String> {
    match valor {
        Valor::Entero(v) => Some(texto_eisa(*v)),
        Valor::Cadena(s) => Some(s.clone()),
        _ => None,
    }
}

/// Valor numérico de un `_UID` (entero, o cadena decimal o `0x` hexadecimal).
fn numero_uid(valor: &Valor) -> Option<u64> {
    match valor {
        Valor::Entero(v) => Some(*v),
        Valor::Cadena(s) => {
            let s = s.trim();
            match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                Some(hex) => u64::from_str_radix(hex, 16).ok(),
                None => s.parse().ok(),
            }
        }
        _ => None,
    }
}

// --- Recursos -------------------------------------------------------------------------

/// El primer Generic Register de una plantilla de recursos; `None` si no hay
/// o si es el registro nulo (todo en cero).
pub(super) fn registro_de(plantilla: &[u8]) -> Result<Option<DireccionGenerica>, ErrorAml> {
    for recurso in recursos::decodificar(plantilla)? {
        if let Recurso::RegistroGenerico {
            espacio,
            ancho_bits,
            desplazamiento_bits,
            acceso,
            direccion,
        } = recurso
        {
            if espacio == 0 && ancho_bits == 0 && desplazamiento_bits == 0 && acceso == 0 && direccion == 0 {
                return Ok(None);
            }
            return Ok(Some(DireccionGenerica::nueva(
                espacio,
                ancho_bits,
                desplazamiento_bits,
                acceso,
                direccion,
            )));
        }
    }
    Ok(None)
}

fn es_interrupcion(recurso: &Recurso) -> bool {
    matches!(recurso, Recurso::Irq { .. } | Recurso::Interrupcion { .. })
}

fn estado_c_de(valor: &Valor) -> Result<Option<EstadoC>, ErrorAml> {
    let campos = valor
        .como_paquete()
        .filter(|p| p.len() >= 4)
        .ok_or_else(|| fallo!(Formato, "un estado de _CST no es un paquete de 4 elementos"))?;
    let plantilla = campos[0]
        .como_bufer()
        .ok_or_else(|| fallo!(TipoInvalido, "el registro de un estado de _CST no es un búfer"))?;
    let entero = |i: usize, nombre: &str| {
        campos[i]
            .como_entero()
            .ok_or_else(|| fallo!(TipoInvalido, "{} de un estado de _CST no es un entero", nombre))
    };
    let tipo = entero(1, "el tipo")?;
    let latencia = entero(2, "la latencia")?;
    let potencia = entero(3, "el consumo")?;
    let Some(registro) = registro_de(plantilla)? else {
        return Ok(None);
    };
    Ok(Some(EstadoC {
        registro,
        tipo: tipo.min(u64::from(u8::MAX)) as u8,
        latencia_us: latencia.min(u64::from(u32::MAX)) as u32,
        potencia_mw: potencia.min(u64::from(u32::MAX)) as u32,
    }))
}

fn entrada_cpc(valor: Option<&Valor>) -> Result<EntradaCpc, ErrorAml> {
    Ok(match valor {
        None | Some(Valor::Ninguno) => EntradaCpc::Ausente,
        Some(Valor::Entero(v)) => EntradaCpc::Entero(*v),
        Some(Valor::Bufer(b)) => match registro_de(b)? {
            Some(r) => EntradaCpc::Registro(r),
            None => EntradaCpc::Ausente,
        },
        Some(otro) => return Err(fallo!(TipoInvalido, "entrada de _CPC no válida: {}", otro)),
    })
}

// --- Dentro del intérprete -------------------------------------------------------------

impl Interprete {
    /// Evalúa una ruta absoluta si existe; `None` si no existe.
    fn evaluar_si_existe(&mut self, ruta: &str, argumentos: Vec<Dato>) -> Result<Option<Valor>, ErrorAml> {
        let Ok(id) = self.buscar_texto(ruta) else {
            return Ok(None);
        };
        let dato = self.evaluar_nodo(id, argumentos)?;
        Ok(Some(self.a_valor(&dato, 0)?))
    }

    /// Valor del hijo `nombre` de `id`, evaluado, si existe.
    pub(super) fn valor_hijo(&mut self, id: IdNodo, nombre: &[u8; 4]) -> Result<Option<Valor>, ErrorAml> {
        match self.evaluar_hijo(id, nombre)? {
            Some(dato) => Ok(Some(self.a_valor(&dato, 0)?)),
            None => Ok(None),
        }
    }

    /// `true` si `_HID` o algún `_CID` del aparato es uno de `buscados`.
    pub(super) fn tiene_id(&mut self, id: IdNodo, buscados: &[&str]) -> Result<bool, ErrorAml> {
        let coincide = |valor: &Valor| texto_id(valor).is_some_and(|t| buscados.contains(&t.as_str()));
        if self.valor_hijo(id, b"_HID")?.is_some_and(|v| coincide(&v)) {
            return Ok(true);
        }
        Ok(match self.valor_hijo(id, b"_CID")? {
            Some(Valor::Paquete(p)) => p.iter().any(coincide),
            Some(otro) => coincide(&otro),
            None => false,
        })
    }

    /// `true` si el aparato es un puente raíz PCI (PNP0A03 o PNP0A08).
    pub(super) fn es_puente_raiz(&mut self, id: IdNodo) -> Result<bool, ErrorAml> {
        self.tiene_id(id, &IDS_PUENTE_RAIZ)
    }

    fn es_aparato(&self, id: IdNodo) -> bool {
        matches!(self.espacio.objeto(id), Some(Objeto::Dispositivo))
    }

    // --- PCI ----------------------------------------------------------------------------

    /// Los puentes raíz del espacio de nombres con su segmento y primer bus.
    fn puentes_raiz(&mut self) -> Result<Vec<PuenteRaiz>, ErrorAml> {
        let aparatos: Vec<IdNodo> = self.espacio.preorden().into_iter().filter(|&id| self.es_aparato(id)).collect();
        let mut lista = Vec::new();
        for id in aparatos {
            match self.es_puente_raiz(id) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => {
                    crate::depurar!("AML: no se pudo identificar {}: {}", self.espacio.ruta(id), e);
                    continue;
                }
            }
            let segmento = (self.entero_hijo(id, b"_SEG")?.unwrap_or(0) & 0xFFFF) as u16;
            let bus = self.bus_base(id)?;
            lista.push(PuenteRaiz { ruta: self.espacio.ruta(id), segmento, bus });
        }
        Ok(lista)
    }

    /// Primer bus de un puente raíz: `_BBN`, o el inicio del rango de buses de su `_CRS`, o 0.
    pub(super) fn bus_base(&mut self, puente: IdNodo) -> Result<u8, ErrorAml> {
        if let Some(bbn) = self.entero_hijo(puente, b"_BBN")? {
            return Ok((bbn & 0xFF) as u8);
        }
        if let Some(Valor::Bufer(crs)) = self.valor_hijo(puente, b"_CRS")? {
            for recurso in recursos::decodificar(&crs)? {
                if let Recurso::Espacio(e) = recurso {
                    if e.tipo_recurso == 2 {
                        return Ok((e.minimo & 0xFF) as u8);
                    }
                }
            }
        }
        Ok(0)
    }

    /// El aparato del espacio de nombres que representa el bus `segmento:bus`.
    fn nodo_de_bus(&mut self, segmento: u16, bus: u8) -> Result<Option<IdNodo>, ErrorAml> {
        let aparatos: Vec<IdNodo> = self
            .espacio
            .preorden()
            .into_iter()
            .filter(|&id| self.es_aparato(id))
            .collect();
        for id in aparatos {
            match self.es_puente_raiz(id) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => {
                    crate::depurar!("AML: no se pudo identificar {}: {}", self.espacio.ruta(id), e);
                    continue;
                }
            }
            let segmento_raiz = (self.entero_hijo(id, b"_SEG")?.unwrap_or(0) & 0xFFFF) as u16;
            if segmento_raiz != segmento {
                continue;
            }
            let base = self.bus_base(id)?;
            if base == bus {
                return Ok(Some(id));
            }
            if let Some(nodo) = self.buscar_bajo_puente(id, segmento, base, bus)? {
                return Ok(Some(nodo));
            }
        }
        Ok(None)
    }

    /// Baja por los puentes PCI declarados debajo de `raiz` (leyendo su bus
    /// secundario en la configuración) hasta el que tiene `buscado` como bus secundario.
    fn buscar_bajo_puente(&mut self, raiz: IdNodo, segmento: u16, bus_raiz: u8, buscado: u8) -> Result<Option<IdNodo>, ErrorAml> {
        let mut pendientes = alloc::vec![(raiz, bus_raiz)];
        while let Some((nodo, bus_nodo)) = pendientes.pop() {
            for hijo in self.espacio.hijos_en_orden(nodo) {
                if !self.es_aparato(hijo) {
                    continue;
                }
                let adr = match self.entero_hijo(hijo, b"_ADR") {
                    Ok(Some(adr)) => adr,
                    Ok(None) => continue,
                    Err(e) => {
                        crate::depurar!("AML: _ADR de {} falló: {}", self.espacio.ruta(hijo), e);
                        continue;
                    }
                };
                let dir = DirPci {
                    segmento,
                    bus: bus_nodo,
                    dispositivo: ((adr >> 16) & 0x1F) as u8,
                    funcion: (adr & 0x07) as u8,
                };
                if self.leer_config(dir, 0x00, 2)? == 0xFFFF {
                    continue;
                }
                let cabecera = self.leer_config(dir, 0x0E, 1)? & 0x7F;
                if cabecera != 1 && cabecera != 2 {
                    continue;
                }
                let secundario = self.leer_config(dir, 0x19, 1)? as u8;
                if secundario == buscado {
                    return Ok(Some(hijo));
                }
                // Los buses crecen hacia abajo; así un puente mal programado no hace un ciclo.
                if secundario > bus_nodo {
                    pendientes.push((hijo, secundario));
                }
            }
        }
        Ok(None)
    }

    fn rutas_de_bus(&mut self, segmento: u16, bus: u8) -> Result<Vec<RutaPci>, ErrorAml> {
        let Some(nodo) = self.nodo_de_bus(segmento, bus)? else {
            crate::aviso!(
                "AML: ningún aparato del espacio de nombres representa el bus PCI {:04x}:{:02x}",
                segmento,
                bus
            );
            return Ok(Vec::new());
        };
        let ruta = self.espacio.ruta(nodo);
        let entradas = match self.valor_hijo(nodo, b"_PRT")? {
            Some(Valor::Paquete(p)) => p,
            Some(otro) => return Err(fallo!(TipoInvalido, "_PRT de {} no es un paquete: {}", ruta, otro)),
            None => {
                crate::aviso!("AML: {} no tiene _PRT", ruta);
                return Ok(Vec::new());
            }
        };
        let mut rutas = Vec::new();
        for (i, entrada) in entradas.iter().enumerate() {
            match self.ruta_de_entrada(entrada) {
                Ok(Some(r)) => rutas.push(r),
                Ok(None) => {}
                Err(e) => crate::aviso!("AML: la entrada {} del _PRT de {} no sirve: {}", i, ruta, e),
            }
        }
        crate::depurar!("AML: {} rutas de interrupción en el _PRT de {}", rutas.len(), ruta);
        Ok(rutas)
    }

    /// Una entrada de `_PRT`: `Package { dirección, pin, fuente, índice }`.
    fn ruta_de_entrada(&mut self, entrada: &Valor) -> Result<Option<RutaPci>, ErrorAml> {
        let campos = entrada
            .como_paquete()
            .filter(|p| p.len() >= 4)
            .ok_or_else(|| fallo!(Formato, "no es un paquete de 4 elementos"))?;
        let entero = |i: usize| {
            campos[i]
                .como_entero()
                .ok_or_else(|| fallo!(TipoInvalido, "el elemento {} no es un entero", i))
        };
        let direccion = entero(0)?;
        let pin = entero(1)?;
        let indice = entero(3)?;
        if pin > 3 {
            return Err(fallo!(Formato, "pin {} fuera de INTA–INTD", pin));
        }
        let gsi = match &campos[2] {
            // Fuente 0: el índice es directamente la interrupción global.
            Valor::Entero(_) => indice,
            Valor::Referencia(enlace) | Valor::Cadena(enlace) => match self.interrupcion_de_enlace(enlace, indice)? {
                Some(linea) => u64::from(linea),
                None => return Ok(None),
            },
            otro => return Err(fallo!(TipoInvalido, "fuente no válida: {}", otro)),
        };
        let gsi = u32::try_from(gsi).map_err(|_| fallo!(FueraDeRango, "interrupción {:#x} fuera de rango", gsi))?;
        Ok(Some(RutaPci {
            dispositivo: ((direccion >> 16) & 0x1F) as u8,
            pin: pin as u8,
            gsi,
        }))
    }

    /// Interrupción asignada a un aparato de enlace (`PNP0C0F`), de su `_CRS`:
    /// el descriptor número `indice`, o el primero de interrupción si ese no lo es.
    fn interrupcion_de_enlace(&mut self, enlace: &str, indice: u64) -> Result<Option<u32>, ErrorAml> {
        let id = self.buscar_texto(enlace)?;
        let plantilla = match self.valor_hijo(id, b"_CRS")? {
            Some(Valor::Bufer(b)) => b,
            Some(otro) => return Err(fallo!(TipoInvalido, "_CRS de {} no es un búfer: {}", enlace, otro)),
            None => return Err(fallo!(NoEncontrado, "el enlace {} no tiene _CRS", enlace)),
        };
        let lista = recursos::decodificar(&plantilla)?;
        let elegido = usize::try_from(indice)
            .ok()
            .and_then(|i| lista.get(i))
            .filter(|r| es_interrupcion(r))
            .or_else(|| lista.iter().find(|r| es_interrupcion(r)));
        let linea = match elegido {
            Some(Recurso::Irq { lineas, .. }) if *lineas != 0 => Some(lineas.trailing_zeros()),
            Some(Recurso::Interrupcion { lineas, .. }) => lineas.first().copied(),
            _ => None,
        };
        if linea.is_none() {
            crate::aviso!("AML: el enlace {} no tiene una interrupción asignada en su _CRS", enlace);
        }
        Ok(linea)
    }

    // --- Procesadores -------------------------------------------------------------------

    /// El objeto del procesador con UID `uid`: un `Device` ACPI0007 con ese
    /// `_UID`, o un `Processor` con ese ProcessorID o ese `_UID`.
    pub(super) fn procesador(&mut self, uid: u32) -> Option<IdNodo> {
        for id in self.espacio.preorden() {
            let id_procesador = match self.espacio.objeto(id) {
                Some(Objeto::Dispositivo) => None,
                Some(Objeto::Procesador { id: p }) => Some(*p),
                _ => continue,
            };
            if id_procesador.is_some_and(|p| u32::from(p) == uid) {
                return Some(id);
            }
            if id_procesador.is_none() && !self.tiene_id(id, &[ID_PROCESADOR]).unwrap_or(false) {
                continue;
            }
            match self.valor_hijo(id, b"_UID") {
                Ok(Some(v)) if numero_uid(&v) == Some(u64::from(uid)) => return Some(id),
                Ok(_) => {}
                Err(e) => crate::depurar!("AML: _UID de {} falló: {}", self.espacio.ruta(id), e),
            }
        }
        None
    }

    fn estados_c(&mut self, uid: u32) -> Result<Vec<EstadoC>, ErrorAml> {
        let Some(cpu) = self.procesador(uid) else {
            crate::aviso!("AML: no hay objeto de procesador con UID {}", uid);
            return Ok(Vec::new());
        };
        let ruta = self.espacio.ruta(cpu);
        let paquete = match self.valor_hijo(cpu, b"_CST")? {
            Some(Valor::Paquete(p)) => p,
            Some(otro) => return Err(fallo!(TipoInvalido, "_CST de {} no es un paquete: {}", ruta, otro)),
            None => return Ok(Vec::new()),
        };
        let declarados = paquete.first().and_then(Valor::como_entero).unwrap_or(0);
        let mut estados = Vec::new();
        for (i, elemento) in paquete.iter().skip(1).enumerate() {
            match estado_c_de(elemento) {
                Ok(Some(estado)) => estados.push(estado),
                Ok(None) => crate::aviso!("AML: el estado {} del _CST de {} no tiene registro", i + 1, ruta),
                Err(e) => crate::aviso!("AML: el estado {} del _CST de {} no sirve: {}", i + 1, ruta, e),
            }
        }
        if declarados != estados.len() as u64 {
            crate::depurar!(
                "AML: el _CST de {} declara {} estados y se leyeron {}",
                ruta,
                declarados,
                estados.len()
            );
        }
        Ok(estados)
    }

    fn cppc(&mut self, uid: u32) -> Result<Option<Cpc>, ErrorAml> {
        let Some(cpu) = self.procesador(uid) else {
            crate::aviso!("AML: no hay objeto de procesador con UID {}", uid);
            return Ok(None);
        };
        let ruta = self.espacio.ruta(cpu);
        let p = match self.valor_hijo(cpu, b"_CPC")? {
            Some(Valor::Paquete(p)) => p,
            Some(otro) => return Err(fallo!(TipoInvalido, "_CPC de {} no es un paquete: {}", ruta, otro)),
            None => return Ok(None),
        };
        let revision = p
            .get(1)
            .and_then(Valor::como_entero)
            .ok_or_else(|| fallo!(Formato, "_CPC de {} no tiene revisión", ruta))?;
        let e = |i: usize| entrada_cpc(p.get(i));
        Ok(Some(Cpc {
            revision: revision.min(u64::from(u8::MAX)) as u8,
            rendimiento_maximo: e(2)?,
            rendimiento_nominal: e(3)?,
            rendimiento_minimo_no_lineal: e(4)?,
            rendimiento_minimo: e(5)?,
            rendimiento_garantizado: e(6)?,
            rendimiento_deseado: e(7)?,
            minimo: e(8)?,
            maximo: e(9)?,
            tolerancia_reduccion: e(10)?,
            ventana_tiempo: e(11)?,
            vuelta_contador: e(12)?,
            contador_referencia: e(13)?,
            contador_entregado: e(14)?,
            rendimiento_limitado: e(15)?,
            habilitar: e(16)?,
            seleccion_autonoma: e(17)?,
            ventana_actividad: e(18)?,
            preferencia_energia: e(19)?,
            rendimiento_referencia: e(20)?,
            frecuencia_minima: e(21)?,
            frecuencia_nominal: e(22)?,
        }))
    }
}
