//! Revisión de las órdenes que manda un cliente antes de que lleguen a un
//! anillo. Se acepta solo lo que está en las listas: paquetes que dibujan,
//! despachan, copian o sincronizan memoria del propio espacio, y registros de la
//! tubería. Todo lo demás se devuelve con la palabra, el paquete y la causa.
//!
//! Es la primera barrera; la segunda es del aparato, que con un VMID distinto de
//! cero traduce toda dirección por las tablas del cliente.

use alloc::format;
use alloc::string::String;

use super::pm4;
use super::rdna::Rdna;
use super::registros::*;
use crate::interfaz::{Falla, Motor, R};
use crate::motor::perfil::Gen;

fn falla(lugar: usize, palabra: u32, causa: impl Into<String>) -> Falla {
    Falla::nueva(format!("dibujo: orden de cliente rechazada en la palabra {} ({:#010x}): {}", lugar, palabra, causa.into()))
}

/// Revisa una lista entera para el motor donde va a correr. En RDNA los
/// registros permitidos son los de su `Tabla`.
pub fn revisar(motor: Motor, palabras: &[u32], rdna: Option<&Rdna>) -> R<()> {
    if palabras.is_empty() {
        return Err(Falla::nueva("dibujo: orden de cliente vacía"));
    }
    match motor {
        Motor::Graficos => revisar_pm4(palabras, true, rdna),
        Motor::Computo => revisar_pm4(palabras, false, rdna),
        Motor::Copias => revisar_copias(palabras, rdna),
    }
}

/// Registros que un cliente escribe: primero, último y bits que tienen que ir en
/// cero.
type Permiso = (u32, u32, u32);

// Bits de las palabras de recursos de un sombreador que no son de un cliente:
// prioridad, modo privilegiado, modo de depuración y su marca de usuario; y en
// la segunda, el manejador de trampas y las excepciones.
const PRIVILEGIO1: u32 = 3 << 10 | 1 << 20 | 1 << 22;
const TRAMPA: u32 = 1 << 6;

const SOMBREADO_GRAFICOS: [Permiso; 10] = [
    (PIXELES_RECURSOS3, PIXELES_RECURSOS3, 0),
    (PIXELES_CODIGO, PIXELES_CODIGO + 1, 0),
    (PIXELES_RECURSOS1, PIXELES_RECURSOS1, PRIVILEGIO1 | 1 << 28),
    (PIXELES_RECURSOS2, PIXELES_RECURSOS2, TRAMPA | 0x1FF << 16),
    (PIXELES_DATOS, PIXELES_DATOS + DATOS_POR_ETAPA - 1, 0),
    // Con la reserva tardía de vértices, que va detrás.
    (VERTICES_RECURSOS3, VERTICES_RECURSOS3 + 1, 0),
    (VERTICES_CODIGO, VERTICES_CODIGO + 1, 0),
    (VERTICES_RECURSOS1, VERTICES_RECURSOS1, PRIVILEGIO1 | 1 << 30),
    (VERTICES_RECURSOS2, VERTICES_RECURSOS2, TRAMPA | 0x1FF << 13 | 1 << 24),
    (VERTICES_DATOS, VERTICES_DATOS + DATOS_POR_ETAPA - 1, 0),
];

const SOMBREADO_COMPUTO: [Permiso; 6] = [
    (COMPUTO_INICIO, COMPUTO_HILOS + 2, 0),
    (COMPUTO_CODIGO, COMPUTO_CODIGO + 1, 0),
    (COMPUTO_RECURSOS1, COMPUTO_RECURSOS1, PRIVILEGIO1 | 1 << 25),
    (COMPUTO_RECURSOS2, COMPUTO_RECURSOS2, TRAMPA | 3 << 13 | 0x7F << 24),
    (COMPUTO_LIMITES, COMPUTO_UNIDADES_FIN, 0),
    (COMPUTO_DATOS, COMPUTO_DATOS + COMPUTO_DATOS_CUENTA - 1, 0),
];

/// Todos los pone también el estado limpio, así que un cliente no le deja nada
/// al siguiente.
const USUARIO: [Permiso; 5] = [
    (VGT_PRIMITIVA, VGT_TIPO_INDICE, 0),
    (VGT_INDICE_MAXIMO, VGT_INDICE_MAXIMO + 3, 0),
    (VGT_REPETICIONES, VGT_REPETICIONES, 0),
    (IA_GRUPOS, IA_GRUPOS, 0),
    (VGT_BASE_REPETICION, VGT_BASE_REPETICION, 0),
];

fn permitido(lista: &[Permiso], registro: u32, valor: u32) -> Result<(), String> {
    match lista.iter().find(|(a, b, _)| (*a..=*b).contains(&registro)) {
        None => Err(format!("el registro {:#x} no es de un cliente", registro)),
        Some((_, _, prohibidos)) if valor & prohibidos != 0 => {
            Err(format!("el registro {:#x} con {:#x} enciende bits privilegiados ({:#x})", registro, valor, valor & prohibidos))
        }
        Some(_) => Ok(()),
    }
}

fn contexto_permitido(registro: u32, rdna: Option<&Rdna>) -> Result<(), String> {
    let tramos = rdna.map_or(&TRAMOS_CONTEXTO as &[_], |r| r.tabla.tramos);
    let de_cliente = tramos.iter().any(|(a, n)| (*a..a + n).contains(&registro));
    // Reparto de casillas entre los RB y ajustes del repartidor: del aparato
    // entero, no de un dibujo.
    if !de_cliente || registro == SC_REPARTO_FORZADO || registro == WD_AJUSTES {
        return Err(format!("el registro de contexto {:#x} no es de un cliente", registro));
    }
    Ok(())
}

fn revisar_pm4(palabras: &[u32], graficos: bool, rdna: Option<&Rdna>) -> R<()> {
    let mut i = 0;
    while i < palabras.len() {
        let cabeza = palabras[i];
        // Tipo 2 y vacío de una palabra: relleno.
        if cabeza == pm4::RELLENO || cabeza == 0x8000_0000 {
            i += 1;
            continue;
        }
        if cabeza >> 30 != 3 {
            return Err(falla(i, cabeza, format!("paquete de tipo {}, que escribe registros sin control", cabeza >> 30)));
        }
        let largo = (cabeza >> 16 & 0x3FFF) as usize + 1;
        let Some(cuerpo) = palabras.get(i + 1..i + 1 + largo) else {
            return Err(falla(i, cabeza, format!("el paquete pide {} palabras y quedan {}", largo, palabras.len() - i - 1)));
        };
        if cabeza & 0xFF & !pm4::DE_COMPUTO != 0 {
            return Err(falla(i, cabeza, "el paquete trae condición o marcas que no son de un cliente"));
        }
        let orden = (cabeza >> 8) as u8;
        revisar_paquete(orden, cuerpo, graficos, rdna).map_err(|c| falla(i, cabeza, format!("paquete {:#04x}: {}", orden, c)))?;
        i += 1 + largo;
    }
    Ok(())
}

fn exigir(bien: bool, causa: &str) -> Result<(), String> {
    if bien { Ok(()) } else { Err(causa.into()) }
}

fn medir(cuerpo: &[u32], largo: usize) -> Result<(), String> {
    if cuerpo.len() == largo { Ok(()) } else { Err(format!("lleva {} palabras y son {}", cuerpo.len(), largo)) }
}

/// Fuente de los índices: 0 por DMA, 2 contados. Nada de los demás bits.
fn iniciador_dibujo(v: u32) -> Result<(), String> {
    exigir(v == 0 || v == 2, "el iniciador de dibujo pide algo más que índices de memoria o contados")
}

fn iniciador_despacho(v: u32, rdna: Option<&Rdna>) -> Result<(), String> {
    // Encendido, grupos parciales, empezar en cero, medidas en hilos, orden, e
    // invalidación de las cachés de primer nivel.
    const PERMITIDOS: u32 = 1 | 1 << 1 | 1 << 2 | 1 << 5 | 1 << 6 | 1 << 10 | 1 << 11;
    /// Ondas de 32, solo en RDNA.
    const ONDAS_DE_32: u32 = 1 << 15;
    let permitidos = PERMITIDOS | if rdna.is_some() { ONDAS_DE_32 } else { 0 };
    exigir(v & !permitidos == 0, "el iniciador de despacho pide adición ordenada o restauración")
}

/// Registro de datos de usuario donde un dibujo indirecto deja un valor.
fn lugar_indirecto(v: u32, rdna: Option<&Rdna>) -> Result<(), String> {
    let datos = rdna.map_or(VERTICES_DATOS, |r| r.tabla.lugar.gs_datos);
    let r = BASE_SOMBREADO.saturating_add(v);
    exigir(
        (datos..datos + DATOS_POR_ETAPA).contains(&r),
        "el dibujo indirecto deja sus valores fuera de los datos de usuario de vértices",
    )
}

fn revisar_paquete(orden: u8, c: &[u32], graficos: bool, rdna: Option<&Rdna>) -> Result<(), String> {
    let solo_graficos = || exigir(graficos, "no va en el motor de cómputo");
    match orden {
        pm4::NADA => Ok(()),
        pm4::PONER_CONTEXTO => {
            solo_graficos()?;
            registros(c, BASE_CONTEXTO, FIN_CONTEXTO, 0, |r, _| contexto_permitido(r, rdna))
        }
        pm4::PONER_SOMBREADO => registros(c, BASE_SOMBREADO, FIN_SOMBREADO, 0, |r, v| {
            if r >= COMPUTO_INICIO || !graficos {
                permitido(rdna.map_or(&SOMBREADO_COMPUTO as &[_], |k| k.tabla.permiso_computo), r, v)
            } else {
                permitido(rdna.map_or(&SOMBREADO_GRAFICOS as &[_], |k| k.tabla.permiso_graficos), r, v)
            }
        }),
        pm4::PONER_USUARIO | pm4::PONER_USUARIO_INDICE => {
            solo_graficos()?;
            // Los 4 bits altos son el índice del registro.
            registros(c, BASE_USUARIO, FIN_USUARIO, 0xF << 28, |r, v| permitido(rdna.map_or(&USUARIO as &[_], |k| k.tabla.permiso_usuario), r, v))
        }
        pm4::PONER_BASE => {
            medir(c, 3)?;
            exigir(c[0] == 1, "solo se pone la base de los argumentos indirectos")
        }
        pm4::LARGO_INDICES | pm4::TIPO_INDICES | pm4::REPETICIONES | pm4::SINCRONIZAR_PFP => {
            solo_graficos()?;
            medir(c, 1)
        }
        pm4::BASE_INDICES => {
            solo_graficos()?;
            medir(c, 2)
        }
        pm4::DIBUJAR_INDICES => {
            solo_graficos()?;
            medir(c, 5)?;
            iniciador_dibujo(c[4])
        }
        pm4::DIBUJAR_CONTADOS => {
            solo_graficos()?;
            medir(c, 2)?;
            iniciador_dibujo(c[1])
        }
        pm4::DIBUJAR_INDICES_DESDE => {
            solo_graficos()?;
            medir(c, 4)?;
            iniciador_dibujo(c[3])
        }
        pm4::DIBUJAR_INDIRECTO | pm4::DIBUJAR_INDICES_INDIRECTO => {
            solo_graficos()?;
            medir(c, 4)?;
            lugar_indirecto(c[1], rdna)?;
            lugar_indirecto(c[2], rdna)?;
            iniciador_dibujo(c[3])
        }
        pm4::DESPACHAR => {
            medir(c, 4)?;
            iniciador_despacho(c[3], rdna)
        }
        pm4::DESPACHAR_INDIRECTO => {
            // En gráficos, desplazamiento desde la base; en cómputo, dirección.
            medir(c, if graficos { 2 } else { 3 })?;
            iniciador_despacho(c[c.len() - 1], rdna)
        }
        pm4::ESCRIBIR_DATO => {
            exigir(c.len() >= 4, "lleva al menos 4 palabras")?;
            // Destino 2 (L2) o 5 (memoria), por los dos primeros motores del CP;
            // más el avance de dirección, la confirmación y la política de caché.
            const PERMITIDOS: u32 = 0xF << 8 | 1 << 16 | 1 << 20 | 3 << 25 | 3 << 30;
            exigir(c[0] & !PERMITIDOS == 0, "trae bits que no son de un cliente")?;
            exigir(matches!(c[0] >> 8 & 0xF, 2 | 5), "solo escribe en memoria, no en registros ni en la GDS")?;
            exigir(c[0] >> 30 <= 1, "solo por los motores ME o PFP")
        }
        pm4::COPIAR_DATO => {
            medir(c, 5)?;
            const PERMITIDOS: u32 = 0xF | 0xF << 8 | 3 << 13 | 1 << 16 | 1 << 20 | 3 << 25;
            exigir(c[0] & !PERMITIDOS == 0, "trae bits que no son de un cliente")?;
            // Memoria, L2, dato inmediato o reloj de la gráfica.
            exigir(matches!(c[0] & 0xF, 1 | 2 | 5 | 9), "solo copia desde memoria, un dato o el reloj")?;
            exigir(matches!(c[0] >> 8 & 0xF, 2 | 5), "solo copia a memoria, no a registros ni a la GDS")
        }
        pm4::EVENTO => evento(c, graficos, rdna),
        pm4::SOLTAR_MEMORIA => {
            medir(c, 7)?;
            // Fin de tubería, vaciados de color y profundidad, y fin de cómputo o
            // de píxeles, todos con marca de tiempo.
            exigir(matches!(c[0] & 0x3F, 4 | 20 | 40 | 43 | 45 | 47 | 48), "el evento no es de fin de trabajo")?;
            exigir(c[0] & (3 << 6 | 1 << 28 | 7 << 29) == 0, "trae bits que no son de un cliente")?;
            const PERMITIDOS: u32 = 3 << 16 | 7 << 24 | 7 << 29;
            exigir(c[1] & !PERMITIDOS == 0 && c[1] >> 16 & 3 <= 1, "solo escribe en memoria")?;
            exigir(matches!(c[1] >> 24 & 7, 0 | 3), "un cliente no pide interrupciones")?;
            exigir(c[1] >> 29 <= 4, "solo deja un valor o un reloj")
        }
        pm4::DMA => {
            medir(c, 6)?;
            const PERMITIDOS: u32 = 1 | 3 << 13 | 3 << 20 | 3 << 25 | 3 << 29 | 1 << 31;
            exigir(c[0] & !PERMITIDOS == 0, "trae bits que no son de un cliente")?;
            exigir(c[0] >> 29 & 3 != 1 && matches!(c[0] >> 20 & 3, 0 | 3), "la GDS no es de un cliente")?;
            exigir(c[5] & (0xF << 26) == 0, "solo copia entre memoria, no registros")
        }
        pm4::TOMAR_MEMORIA if rdna.is_some() => {
            medir(c, 7)?;
            // El bit alto elige el motor; los demás, y el alto del intervalo,
            // esperan a un contador del aparato entero.
            exigir(c[0] & !(1 << 31) == 0 && c[5] >> 31 == 0, "trae bits que no son de un cliente")
        }
        pm4::TOMAR_MEMORIA => medir(c, 6),
        _ => Err("no está entre los paquetes de un cliente".into()),
    }
}

fn evento(c: &[u32], graficos: bool, rdna: Option<&Rdna>) -> Result<(), String> {
    // Desde RDNA 3 la cuenta de píxeles tiene su propio suceso de volcado.
    let contar_pixeles = if rdna.is_some_and(|r| r.gen_ >= Gen::G11) { 57 } else { 21 };
    let tipo = c[0] & 0x3F;
    exigir(c[0] & !(0x3F | 0xF << 8) == 0, "el evento trae bits que no son de un cliente")?;
    match tipo {
        pm4::EVENTO_FIN_COMPUTO => medir(c, 1),
        // Vaciados de color y profundidad, cortes de grupo y esperas de etapa.
        6 | 14 | pm4::EVENTO_FIN_VERTICES | pm4::EVENTO_FIN_PIXELES | pm4::EVENTO_VACIAR_COLOR_Z | 42 | 44 | 46 | 49 if graficos => medir(c, 1),
        t if t == contar_pixeles && graficos => medir(c, 3),
        _ => Err(format!("el evento {} no es de un cliente", tipo)),
    }
}

/// Revisa un paquete `SET_*`: la primera palabra dice desde dónde, el resto son
/// los valores.
fn registros(c: &[u32], base: u32, fin: u32, bits_indice: u32, permitir: impl Fn(u32, u32) -> Result<(), String>) -> Result<(), String> {
    exigir(c.len() >= 2, "no trae valores")?;
    let desde = c[0] & !bits_indice;
    exigir(desde < fin - base, "empieza fuera de su familia de registros")?;
    for (n, v) in c[1..].iter().enumerate() {
        permitir(base + desde + n as u32, *v)?;
    }
    Ok(())
}

// Paquetes del motor de copias.
const SDMA_NADA: u32 = 0;
const SDMA_COPIAR: u32 = 1;
const SDMA_ESCRIBIR: u32 = 2;
const SDMA_VALLA: u32 = 5;
const SDMA_LLENAR: u32 = 11;
const SUB_LINEAL: u32 = 0;
const SUB_RECTANGULO: u32 = 4;

fn revisar_copias(palabras: &[u32], rdna: Option<&Rdna>) -> R<()> {
    // En RDNA 4 la copia lineal lleva una palabra más y los paquetes tienen bits
    // de compresión.
    let nueva = rdna.is_some_and(|r| r.gen_ == Gen::G12);
    let (copia, de_copia, de_relleno) = if nueva { (8, 1 << 3, 1) } else { (7, 0, 0) };
    let mut i = 0;
    while i < palabras.len() {
        let cabeza = palabras[i];
        let (orden, sub, resto) = (cabeza & 0xFF, cabeza >> 8 & 0xFF, cabeza >> 16);
        // Largo del paquete entero y bits altos de la cabecera que se admiten.
        let (largo, bits) = match (orden, sub) {
            (SDMA_NADA, 0) => (1 + (resto & 0x3FFF) as usize, 0x3FFF),
            (SDMA_COPIAR, SUB_LINEAL) => (copia, de_copia),
            // Tamaño del elemento.
            (SDMA_COPIAR, SUB_RECTANGULO) => (13, 7 << 13 | de_copia),
            (SDMA_ESCRIBIR, SUB_LINEAL) => {
                let cuenta = palabras.get(i + 3).map_or(0, |v| v & 0xF_FFFF);
                (4 + cuenta as usize + 1, 0)
            }
            (SDMA_VALLA, 0) => (4, 0),
            // Ancho del dato con que se llena.
            (SDMA_LLENAR, 0) => (5, 3 << 14 | de_relleno),
            _ => return Err(falla(i, cabeza, format!("la orden de copia {}.{} no es de un cliente", orden, sub))),
        };
        if resto & !bits != 0 {
            return Err(falla(i, cabeza, "la orden de copia trae marcas de cifrado, difusión u otras que no son de un cliente"));
        }
        if palabras.len() - i < largo {
            return Err(falla(i, cabeza, format!("la orden de copia mide {} palabras y quedan {}", largo, palabras.len() - i)));
        }
        i += largo;
    }
    Ok(())
}
