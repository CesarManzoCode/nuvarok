//! Variables de UEFI (NVRAM): espacio del almacén, enumeración, lectura de
//! las variables globales, una variable propia escrita, leída, agrandada y
//! borrada, los errores de la interfaz y el estado vectorial del hilo a
//! través de la llamada al firmware.
//!
//! La única variable que se escribe es `NuvarokPrueba` con el GUID de
//! `GUID_PRUEBA`, y se borra siempre al terminar (también si una
//! comprobación falla en medio); si quedó de una corrida anterior cortada, se
//! borra antes de empezar. Ninguna otra variable de la máquina se toca.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::asm;

use biblioteca as nv;
use nv::Error;
use nv::interfaz::{GuidEfi, Llamada, NombreVariableEfi, TipoRecurso, variable_efi};
use nv::{Recurso, VariableEfi};

use crate::apoyo::hex;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

/// GUID de proveedor de la variable de prueba (aleatorio, solo para esta prueba).
const GUID_PRUEBA: GuidEfi = GuidEfi::nuevo(
    0x1BB1_B086,
    0x367A,
    0x4C9D,
    [0x8D, 0x0E, 0x10, 0x63, 0x36, 0xEA, 0x1A, 0x06],
);
/// Nombre de la variable de prueba.
const NOMBRE_PRUEBA: &str = "NuvarokPrueba";
/// Datos que se escriben y lo que se agrega después.
const DATOS: &[u8] = b"Nuvarok: variable de prueba";
const AGREGADO: &[u8] = b" +agregado";

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("firmware: variables de UEFI");
    informe.probar("EfiVariablesInfo", || info(ctx));
    informe.probar_con("EfiVariableSiguiente (enumerar)", |detalle| enumerar(ctx, detalle));
    informe.probar_con("EfiVariableLeer (globales)", |detalle| globales(ctx, detalle));
    informe.probar_con("EfiVariable escribir, leer, agregar y borrar", |detalle| {
        propia(ctx, detalle)
    });
    informe.probar("EfiVariable* (errores de la interfaz)", || errores(ctx));
    informe.probar("EfiVariableLeer conserva el estado vectorial", || {
        vectorial(ctx)
    });
}

fn texto_guid(g: &GuidEfi) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.datos1,
        g.datos2,
        g.datos3,
        g.datos4[0],
        g.datos4[1],
        g.datos4[2],
        g.datos4[3],
        g.datos4[4],
        g.datos4[5],
        g.datos4[6],
        g.datos4[7]
    )
}

fn texto_atributos(a: u32) -> String {
    let nombres = [
        (variable_efi::NO_VOLATIL, "NV"),
        (variable_efi::ACCESO_ARRANQUE, "BS"),
        (variable_efi::ACCESO_EJECUCION, "RT"),
        (variable_efi::REGISTRO_ERROR_HARDWARE, "HR"),
        (variable_efi::ESCRITURA_AUTENTICADA, "AW"),
        (variable_efi::ESCRITURA_AUTENTICADA_TIEMPO, "AT"),
        (variable_efi::AGREGAR, "AP"),
        (variable_efi::ACCESO_AUTENTICADO_MEJORADO, "EA"),
    ];
    let partes: Vec<&str> = nombres
        .iter()
        .filter(|(bit, _)| a & bit != 0)
        .map(|(_, n)| *n)
        .collect();
    format!("{:#x} ({})", a, partes.join("|"))
}

/// Recurso de solo variables, derivado del raíz: así se usa lo que la
/// interfaz promete a quien recibe esa parte y nada más.
fn recurso(ctx: &Ctx) -> Result<Recurso, Falla> {
    ctx.raiz()?
        .derivar(TipoRecurso::VariablesEfi)
        .en("RecursoDerivar(VariablesEfi)")
}

fn info(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let i = r
        .variables_efi_info(variable_efi::COMUN)
        .en("EfiVariablesInfo(NV|BS|RT)")?;
    exigir(i.almacen_libre <= i.almacen_maximo, || {
        format!(
            "el firmware dice {} bytes libres de {} en total",
            i.almacen_libre, i.almacen_maximo
        )
    })?;
    Ok(dice(
        "pidió el espacio para variables no volátiles",
        format!(
            "almacén {} bytes, libres {}, variable máxima {}",
            i.almacen_maximo, i.almacen_libre, i.variable_maxima
        ),
    ))
}

fn enumerar(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let r = recurso(ctx)?;
    let todas = r.variables_efi().en("EfiVariableSiguiente")?;
    exigir(!todas.is_empty(), || {
        String::from("el firmware no mostró ninguna variable")
    })?;
    for (i, v) in todas.iter().enumerate() {
        if todas[..i].contains(v) {
            return Err(Falla::texto(format!(
                "{} ({}) aparece dos veces en la enumeración",
                v.texto(),
                texto_guid(&v.guid)
            )));
        }
    }
    let globales = todas
        .iter()
        .filter(|v| v.guid == variable_efi::GUID_GLOBAL)
        .count();
    for v in todas.iter().take(16) {
        detalle.push(format!("{} · {}", v.texto(), texto_guid(&v.guid)));
    }
    if todas.len() > 16 {
        detalle.push(format!("… y {} más", todas.len() - 16));
    }
    Ok(dice(
        "recorrió todas las variables visibles",
        format!(
            "{} variables, {} con el GUID global de UEFI, sin repetidas",
            todas.len(),
            globales
        ),
    ))
}

fn globales(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let r = recurso(ctx)?;
    let mut halladas = 0;
    for nombre in ["BootCurrent", "BootOrder", "Timeout", "SecureBoot", "PlatformLang"] {
        match r.variable_efi_leer(nombre, &variable_efi::GUID_GLOBAL) {
            Ok((datos, atributos)) => {
                halladas += 1;
                exigir(atributos & variable_efi::ACCESO_EJECUCION != 0, || {
                    format!(
                        "{} se leyó sin el atributo RT: {}",
                        nombre,
                        texto_atributos(atributos)
                    )
                })?;
                let mostrado = &datos[..datos.len().min(24)];
                let mut linea = format!(
                    "{}: {} bytes, {}, {}",
                    nombre,
                    datos.len(),
                    texto_atributos(atributos),
                    hex(mostrado)
                );
                if nombre == "BootOrder" {
                    let orden: Vec<String> = datos
                        .chunks_exact(2)
                        .map(|c| format!("Boot{:04X}", u16::from_le_bytes([c[0], c[1]])))
                        .collect();
                    linea.push_str(&format!(" = {}", orden.join(", ")));
                }
                detalle.push(linea);
            }
            Err(Error::NoEncontrado) => detalle.push(format!("{}: no existe", nombre)),
            Err(e) => return Err(Falla::con_error(format!("EfiVariableLeer({})", nombre), e)),
        }
    }
    exigir(halladas > 0, || {
        String::from("ninguna de las cinco variables globales existe")
    })?;
    Ok(dice(
        "leyó cinco variables globales de UEFI",
        format!("{} presentes", halladas),
    ))
}

fn propia(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let r = recurso(ctx)?;
    match r.variable_efi_borrar(NOMBRE_PRUEBA, &GUID_PRUEBA) {
        Ok(()) => detalle.push(String::from(
            "quedaba de una corrida anterior y se borró antes de empezar",
        )),
        Err(Error::NoEncontrado) => {}
        Err(e) => return Err(Falla::con_error("EfiVariableBorrar (previa)", e)),
    }
    r.variable_efi_escribir(NOMBRE_PRUEBA, &GUID_PRUEBA, variable_efi::COMUN, DATOS)
        .en("EfiVariableEscribir")?;
    // Desde aquí la variable existe: pase lo que pase, se borra.
    let comprobado = comprobar_propia(&r, detalle);
    let borrado = r.variable_efi_borrar(NOMBRE_PRUEBA, &GUID_PRUEBA);
    let despues = r.variable_efi_leer(NOMBRE_PRUEBA, &GUID_PRUEBA);
    let medido = comprobado?;
    borrado.en("EfiVariableBorrar")?;
    match despues {
        Err(Error::NoEncontrado) => {}
        Ok((datos, _)) => {
            return Err(Falla::texto(format!(
                "después de borrarla sigue existiendo con {} bytes",
                datos.len()
            )));
        }
        Err(e) => return Err(Falla::con_error("EfiVariableLeer tras borrar", e)),
    }
    let enumeradas = r.variables_efi().en("EfiVariableSiguiente tras borrar")?;
    exigir(
        !enumeradas.contains(&VariableEfi {
            nombre: NOMBRE_PRUEBA.encode_utf16().collect(),
            guid: GUID_PRUEBA,
        }),
        || String::from("borrada, pero la enumeración la sigue mostrando"),
    )?;
    Ok(dice(
        format!(
            "escribió {} ({}), la leyó, le agregó datos y la borró",
            NOMBRE_PRUEBA,
            texto_guid(&GUID_PRUEBA)
        ),
        format!("{}; borrada y ausente al leer y al enumerar", medido),
    ))
}

/// Lo que se comprueba mientras la variable de prueba existe.
fn comprobar_propia(r: &Recurso, detalle: &mut Vec<String>) -> R {
    let (datos, atributos) = r
        .variable_efi_leer(NOMBRE_PRUEBA, &GUID_PRUEBA)
        .en("EfiVariableLeer")?;
    detalle.push(format!(
        "leída: {} bytes, {}",
        datos.len(),
        texto_atributos(atributos)
    ));
    exigir(datos == DATOS, || {
        format!("se escribió {} y se leyó {}", hex(DATOS), hex(&datos))
    })?;
    exigir(atributos == variable_efi::COMUN, || {
        format!(
            "se escribió con {} y se leyó con {}",
            texto_atributos(variable_efi::COMUN),
            texto_atributos(atributos)
        )
    })?;

    let todas = r.variables_efi().en("EfiVariableSiguiente")?;
    let propia = VariableEfi {
        nombre: NOMBRE_PRUEBA.encode_utf16().collect(),
        guid: GUID_PRUEBA,
    };
    exigir(todas.contains(&propia), || {
        format!(
            "escrita, pero no aparece entre las {} variables enumeradas",
            todas.len()
        )
    })?;

    // Búfer chico: la llamada directa dice el tamaño necesario sin escribir.
    let nombre: Vec<u16> = NOMBRE_PRUEBA.encode_utf16().collect();
    let mut chico = [0u8; 4];
    match nv::llamada::efi_variable_leer(r.en_bruto(), &nombre, &GUID_PRUEBA, &mut chico) {
        Err(e) if e.es_bufer_chico() => exigir(e.extra == DATOS.len() as u64, || {
            format!(
                "con búfer chico pidió {} bytes y la variable mide {}",
                e.extra,
                DATOS.len()
            )
        })?,
        Err(e) => return Err(Falla::con_error("EfiVariableLeer con búfer chico", e.error)),
        Ok((n, _)) => {
            return Err(Falla::texto(format!(
                "con un búfer de 4 bytes leyó {} y debía dar BuferChico",
                n
            )));
        }
    }

    let agregar = variable_efi::COMUN | variable_efi::AGREGAR;
    let agregado = match r.variable_efi_escribir(NOMBRE_PRUEBA, &GUID_PRUEBA, agregar, AGREGADO) {
        Ok(()) => {
            let (datos, _) = r
                .variable_efi_leer(NOMBRE_PRUEBA, &GUID_PRUEBA)
                .en("EfiVariableLeer tras agregar")?;
            let mut esperado = Vec::from(DATOS);
            esperado.extend_from_slice(AGREGADO);
            exigir(datos == esperado, || {
                format!("tras agregar se esperaba {} y se leyó {}", hex(&esperado), hex(&datos))
            })?;
            format!("agregar: {} bytes", datos.len())
        }
        // Agregar es opcional para variables sin autenticación en algunos
        // firmwares: se dice, no se cuenta como fallo de la interfaz.
        Err(Error::ArgumentoInvalido) | Err(Error::NoSoportado) => {
            String::from("el firmware no admite agregar a esta variable")
        }
        Err(e) => return Err(Falla::con_error("EfiVariableEscribir(AGREGAR)", e)),
    };
    detalle.push(agregado.clone());
    Ok(format!(
        "{} bytes leídos iguales, {}, búfer chico pide {}",
        DATOS.len(),
        agregado,
        DATOS.len()
    ))
}

fn errores(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let mut casos = 0;
    let mut esperar = |que: &str, obtenido: Result<(), Error>, esperado: Error| -> Result<(), Falla> {
        casos += 1;
        match obtenido {
            Err(e) if e == esperado => Ok(()),
            Err(e) => Err(Falla::texto(format!(
                "{}: devolvió {:?} y se esperaba {:?}",
                que, e, esperado
            ))),
            Ok(()) => Err(Falla::texto(format!(
                "{}: salió bien y se esperaba {:?}",
                que, esperado
            ))),
        }
    };
    esperar(
        "leer una variable que no existe",
        r.variable_efi_leer("NuvarokNoExiste", &GUID_PRUEBA).map(|_| ()),
        Error::NoEncontrado,
    )?;
    esperar(
        "borrar una variable que no existe",
        r.variable_efi_borrar("NuvarokNoExiste", &GUID_PRUEBA),
        Error::NoEncontrado,
    )?;
    esperar(
        "nombre con un 0 en medio",
        r.variable_efi_leer("Nuva\0rok", &GUID_PRUEBA).map(|_| ()),
        Error::ArgumentoInvalido,
    )?;
    esperar(
        "nombre vacío",
        r.variable_efi_leer("", &GUID_PRUEBA).map(|_| ()),
        Error::ArgumentoInvalido,
    )?;
    let largo: String = core::iter::repeat_n('x', variable_efi::MAX_NOMBRE + 1).collect();
    esperar(
        "nombre más largo que el máximo",
        r.variable_efi_leer(&largo, &GUID_PRUEBA).map(|_| ()),
        Error::FueraDeRango,
    )?;
    esperar(
        "atributos fuera de los de UEFI",
        r.variable_efi_escribir(NOMBRE_PRUEBA, &GUID_PRUEBA, 1 << 8, DATOS),
        Error::ArgumentoInvalido,
    )?;
    esperar(
        "datos más grandes que el máximo",
        nv::llamada::efi_variable_escribir(
            r.en_bruto(),
            &NOMBRE_PRUEBA.encode_utf16().collect::<Vec<u16>>(),
            &GUID_PRUEBA,
            variable_efi::COMUN,
            // El núcleo mira el largo antes de copiar los datos.
            &alloc::vec![0u8; variable_efi::MAX_DATOS + 1],
        ),
        Error::FueraDeRango,
    )?;
    let otro = ctx
        .raiz()?
        .derivar(TipoRecurso::Acpi)
        .en("RecursoDerivar(Acpi)")?;
    esperar(
        "recurso de otra parte (ACPI)",
        otro.variable_efi_leer("BootOrder", &variable_efi::GUID_GLOBAL).map(|_| ()),
        Error::SinDerechos,
    )?;
    esperar(
        "manija cerrada",
        nv::llamada::efi_variable_borrar(0x7FFF_FFFF, &[0x41], &GUID_PRUEBA),
        Error::ManijaInvalida,
    )?;
    // Después de todo esto, la variable de prueba no existe.
    esperar(
        "la variable de prueba no quedó escrita",
        r.variable_efi_leer(NOMBRE_PRUEBA, &GUID_PRUEBA).map(|_| ()),
        Error::NoEncontrado,
    )?;
    Ok(dice(
        "probó nombres, atributos, tamaños y recursos inválidos",
        format!("los {} casos dieron el error esperado", casos),
    ))
}

/// Pone una marca en xmm15 y un MXCSR distinto del inicial, llama a
/// `EfiVariableLeer` (que entra al firmware) y comprueba que los dos vuelven
/// iguales: la interfaz promete conservar el estado vectorial en toda llamada.
fn vectorial(ctx: &Ctx) -> R {
    let r = recurso(ctx)?;
    let nombre: Vec<u16> = "BootOrder".encode_utf16().collect();
    let pedido = NombreVariableEfi {
        nombre: nombre.as_ptr() as u64,
        largo_nombre: nombre.len() as u64,
        guid: variable_efi::GUID_GLOBAL,
    };
    let mut bufer = [0u8; 64];
    let marca: u64 = 0x0123_4567_89AB_CDEF;
    // MXCSR inicial (0x1F80) con redondeo hacia cero (bits 13 y 14).
    let mxcsr_prueba: u32 = 0x7F80;
    let mut mxcsr_original: u32 = 0;
    let mut mxcsr_despues: u32 = 0;
    let leido: u64;
    let rax: i64;
    // SEGURIDAD: el bloque guarda el MXCSR del programa y lo restaura al
    // final; xmm15 no se declara porque el programa se compila sin SSE y el
    // compilador nunca lo usa. Los punteros apuntan a variables vivas de esta
    // función. `syscall` destruye rcx y r11 (declarados) y devuelve en rax y rdx.
    unsafe {
        asm!(
            "stmxcsr dword ptr [{original}]",
            "ldmxcsr dword ptr [{prueba}]",
            "movq xmm15, {marca}",
            "syscall",
            "movq {leido}, xmm15",
            "stmxcsr dword ptr [{despues}]",
            "ldmxcsr dword ptr [{original}]",
            original = in(reg) &raw mut mxcsr_original,
            prueba = in(reg) &raw const mxcsr_prueba,
            despues = in(reg) &raw mut mxcsr_despues,
            marca = in(reg) marca,
            leido = out(reg) leido,
            inout("rax") Llamada::EfiVariableLeer as u64 => rax,
            in("rdi") r.en_bruto() as u64,
            in("rsi") &raw const pedido as u64,
            inout("rdx") bufer.as_mut_ptr() as u64 => _,
            in("r10") bufer.len() as u64,
            out("rcx") _,
            out("r11") _,
        );
    }
    let resultado = nv::interfaz::resultado(rax);
    match resultado {
        Ok(_) | Err(Error::NoEncontrado) | Err(Error::BuferChico) => {}
        Err(e) => return Err(Falla::con_error("EfiVariableLeer(BootOrder)", e)),
    }
    exigir(leido == marca, || {
        format!("xmm15 era {:#018x} y volvió {:#018x}", marca, leido)
    })?;
    exigir(mxcsr_despues == mxcsr_prueba, || {
        format!("MXCSR era {:#x} y volvió {:#x}", mxcsr_prueba, mxcsr_despues)
    })?;
    Ok(dice(
        "marcó xmm15 y MXCSR y entró al firmware",
        format!(
            "xmm15 = {:#018x} y MXCSR = {:#x} intactos ({:?})",
            leido,
            mxcsr_despues,
            resultado.map(|_| ())
        ),
    ))
}
