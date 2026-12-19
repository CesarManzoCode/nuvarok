//! Plataforma: tablas y objetos de ACPI, y energía (estados de reposo,
//! frecuencia, eventos). Nunca apaga, reinicia ni suspende la máquina.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Error;
use nv::interfaz::{PoliticaFrecuencia, evento_energia, valor_acpi};
use nv::tiempo::Instante;

use crate::apoyo::hex;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("plataforma: ACPI y energía");
    informe.probar_con("AcpiTabla (cabeceras)", |detalle| tablas(ctx, detalle));
    informe.probar("AcpiEvaluar(\\_S5)", || estado_s5(ctx));
    informe.probar("AcpiEvaluar(\\_S3)", || estado_s3(ctx));
    informe.probar_con("AcpiEvaluar (otros objetos)", |detalle| objetos(ctx, detalle));
    informe.probar("EnergiaInfo", || info(ctx));
    informe.probar("EnergiaFrecuencia (cambiar y restaurar)", || frecuencia(ctx));
    informe.probar("RelojParedAjustar (sin corrección)", || reloj(ctx));
    informe.probar("EnergiaEventos", || eventos(ctx));
}

fn texto_firma(firma: &[u8; 4]) -> String {
    String::from_utf8_lossy(firma).into_owned()
}

fn tablas(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let raiz = ctx.raiz()?;
    let firmas: [&[u8; 4]; 8] = [
        b"FACP", b"DSDT", b"APIC", b"MCFG", b"HPET", b"IVRS", b"SSDT", b"FACS",
    ];
    let mut halladas = 0;
    for firma in firmas {
        match raiz.acpi_tabla(firma, 0) {
            Ok(tabla) => {
                halladas += 1;
                if tabla.len() < 36 {
                    return Err(Falla::texto(format!(
                        "la tabla {} mide {} bytes y su cabecera mide 36",
                        texto_firma(firma),
                        tabla.len()
                    )));
                }
                let largo = u32::from_le_bytes([tabla[4], tabla[5], tabla[6], tabla[7]]);
                let revision = tabla[8];
                let oem = String::from_utf8_lossy(&tabla[10..16]).into_owned();
                let id_oem = String::from_utf8_lossy(&tabla[16..24]).into_owned();
                // FACS no tiene la cabecera común (su firma sí y su largo en el byte 4).
                if firma != b"FACS" {
                    exigir(&tabla[0..4] == firma, || {
                        format!("la tabla pedida como {} dice ser {:?}", texto_firma(firma), &tabla[0..4])
                    })?;
                    exigir(largo as usize == tabla.len(), || {
                        format!(
                            "la cabecera de {} dice {} bytes y llegaron {}",
                            texto_firma(firma),
                            largo,
                            tabla.len()
                        )
                    })?;
                }
                let suma = tabla.iter().fold(0u8, |a, b| a.wrapping_add(*b));
                detalle.push(format!(
                    "{}: {} bytes, revisión {}, OEM «{}» «{}», suma de comprobación {}",
                    texto_firma(firma),
                    tabla.len(),
                    revision,
                    oem.trim(),
                    id_oem.trim(),
                    if suma == 0 || firma == b"FACS" { "correcta" } else { "INCORRECTA" }
                ));
            }
            Err(Error::NoEncontrado) => {
                detalle.push(format!("{}: ausente", texto_firma(firma)));
            }
            Err(e) => {
                return Err(Falla::con_error(format!("AcpiTabla({})", texto_firma(firma)), e));
            }
        }
    }
    for obligatoria in [b"FACP", b"DSDT"] {
        raiz.acpi_tabla(obligatoria, 0)
            .map_err(|e| Falla::con_error(format!("la tabla obligatoria {}", texto_firma(obligatoria)), e))?;
    }
    Ok(dice(
        "pidió 8 tablas ACPI y revisó su cabecera, largo y suma",
        format!("{} presentes; FACP y DSDT obligatorias están", halladas),
    ))
}

/// Describe un valor serializado de `AcpiEvaluar`: tipo y datos.
fn describir(bytes: &[u8]) -> String {
    if bytes.len() < 4 {
        return format!("{} bytes: {}", bytes.len(), hex(bytes));
    }
    let tipo = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let datos = &bytes[4..];
    let nombre = match tipo {
        valor_acpi::NINGUNO => "ninguno",
        valor_acpi::ENTERO => "entero",
        valor_acpi::CADENA => "cadena",
        valor_acpi::BUFER => "búfer",
        valor_acpi::PAQUETE => "paquete",
        valor_acpi::REFERENCIA => "referencia",
        _ => "tipo desconocido",
    };
    let mostrado = &datos[..datos.len().min(24)];
    let mut texto = format!("{} ({} bytes de datos): {}", nombre, datos.len(), hex(mostrado));
    if tipo == valor_acpi::ENTERO && datos.len() >= 8 {
        let valor = u64::from_le_bytes([
            datos[0], datos[1], datos[2], datos[3], datos[4], datos[5], datos[6], datos[7],
        ]);
        texto.push_str(&format!(" = {:#x}", valor));
    }
    if tipo == valor_acpi::CADENA {
        texto.push_str(&format!(" = «{}»", String::from_utf8_lossy(datos).trim_end_matches('\0')));
    }
    texto
}

fn estado_s5(ctx: &Ctx) -> R {
    let inicio = Instante::ahora();
    let valor = ctx.raiz()?.acpi_evaluar("\\_S5", None).en("AcpiEvaluar(\\_S5)")?;
    let tardo = inicio.transcurrido();
    exigir(valor.len() >= 4, || format!("\\_S5 devolvió solo {} bytes", valor.len()))?;
    let tipo = u32::from_le_bytes([valor[0], valor[1], valor[2], valor[3]]);
    exigir(tipo == valor_acpi::PAQUETE, || {
        format!("\\_S5 debía ser un paquete y es de tipo {}", tipo)
    })?;
    Ok(dice(
        "evaluó el objeto \\_S5 (apagado) del intérprete AML",
        format!("{} en {}", describir(&valor), tardo),
    ))
}

fn estado_s3(ctx: &Ctx) -> R {
    match ctx.raiz()?.acpi_evaluar("\\_S3", None) {
        Ok(valor) => Ok(dice(
            "evaluó el objeto \\_S3 (suspensión a memoria)",
            describir(&valor),
        )),
        Err(Error::NoEncontrado) => Ok(dice(
            "evaluó el objeto \\_S3 (suspensión a memoria)",
            "no existe en esta máquina (NoEncontrado), respuesta válida",
        )),
        Err(e) => Err(Falla::con_error("AcpiEvaluar(\\_S3)", e)),
    }
}

fn objetos(ctx: &Ctx, detalle: &mut Vec<String>) -> R {
    let raiz = ctx.raiz()?;
    let rutas = [
        "\\_S0", "\\_S4", "\\_PIC", "\\_SB.PCI0._HID", "\\_SB.PCI0._CID", "\\_SB.PCI0._UID",
        "\\_SB.PCI0._ADR", "\\_SB.PWRB._HID", "\\_SB.SLPB._HID", "\\_SB.LID0._STA", "\\_SB.AC._PSR",
        "\\_SB.BAT0._STA", "\\_SB.PCI0.LPC0.EC0._STA", "\\_SB.PCI0.SBRG.EC0._STA", "\\_SB._INI",
        "\\_GPE._INI", "\\_TZ.THRM._TMP", "\\_SB.PCI0.GP17.XHC0._ADR", "\\_OSI",
    ];
    let mut evaluadas = 0;
    let mut ausentes = 0;
    let mut con_error = 0;
    for ruta in rutas {
        match raiz.acpi_evaluar(ruta, None) {
            Ok(valor) => {
                evaluadas += 1;
                detalle.push(format!("{} → {}", ruta, describir(&valor)));
            }
            Err(Error::NoEncontrado) => ausentes += 1,
            Err(e) => {
                con_error += 1;
                detalle.push(format!("{} → error {:?} ({})", ruta, e, e.nombre()));
            }
        }
    }
    Ok(dice(
        format!("evaluó {} rutas candidatas del espacio de nombres ACPI", rutas.len()),
        format!(
            "{} evaluadas, {} no existen en esta máquina, {} con error del intérprete (listadas debajo)",
            evaluadas, ausentes, con_error
        ),
    ))
}

fn info(ctx: &Ctx) -> R {
    let info = ctx.raiz()?.info_energia().en("EnergiaInfo")?;
    let mut reposo = String::new();
    for n in 0..6 {
        if info.estados_reposo & (1 << n) != 0 {
            reposo.push_str(&format!("S{} ", n));
        }
    }
    let control = match info.control_frecuencia {
        1 => "CPPC",
        2 => "estados P",
        0 => "ninguno",
        _ => "desconocido",
    };
    exigir(info.estados_reposo & (1 << 5) != 0, || {
        format!("los estados de reposo ({:#x}) no incluyen S5", info.estados_reposo)
    })?;
    exigir(
        info.frecuencia_minima_mhz <= info.frecuencia_nominal_mhz
            && info.frecuencia_nominal_mhz <= info.frecuencia_maxima_mhz.max(info.frecuencia_nominal_mhz),
        || {
            format!(
                "frecuencias incoherentes: mínima {}, nominal {}, máxima {}",
                info.frecuencia_minima_mhz, info.frecuencia_nominal_mhz, info.frecuencia_maxima_mhz
            )
        },
    )?;
    Ok(dice(
        "leyó la información de energía de la máquina",
        format!(
            "reposo {}, control de frecuencia {}, {}-{}-{} MHz (mín-nominal-máx), {} estados C, política modo {} valor {} preferencia {}; sin sensor de temperatura en la interfaz",
            reposo.trim_end(),
            control,
            info.frecuencia_minima_mhz,
            info.frecuencia_nominal_mhz,
            info.frecuencia_maxima_mhz,
            info.estados_c,
            info.politica.modo,
            info.politica.valor,
            info.politica.preferencia
        ),
    ))
}

fn frecuencia(ctx: &Ctx) -> R {
    let raiz = ctx.raiz()?;
    let original = raiz.info_energia().en("EnergiaInfo")?.politica;
    let mut texto = String::new();
    let mut fallo: Option<Falla> = None;
    for (modo, valor, nombre) in [(1u32, 0u32, "máximo rendimiento"), (2, 0, "ahorro"), (3, 128, "fija")] {
        let politica = PoliticaFrecuencia {
            modo,
            valor,
            preferencia: original.preferencia,
            _relleno: 0,
        };
        let resultado = raiz.frecuencia(&politica).en("EnergiaFrecuencia").and_then(|()| {
            let leida = raiz.info_energia().en("EnergiaInfo")?.politica;
            exigir(leida.modo == modo, || {
                format!("se fijó el modo {} ({}) y la información dice {}", modo, nombre, leida.modo)
            })?;
            texto.push_str(nombre);
            texto.push_str("; ");
            Ok(())
        });
        if let Err(f) = resultado {
            fallo = Some(f);
            break;
        }
    }
    // Se restaura siempre la política original, haya fallado algo o no.
    let restaurada = raiz.frecuencia(&original).en("EnergiaFrecuencia(restaurar)");
    if let Some(f) = fallo {
        return Err(f);
    }
    restaurada?;
    let ahora = raiz.info_energia().en("EnergiaInfo")?.politica;
    exigir(ahora.modo == original.modo && ahora.valor == original.valor, || {
        format!(
            "la política no volvió a su valor: era modo {} valor {} y quedó modo {} valor {}",
            original.modo, original.valor, ahora.modo, ahora.valor
        )
    })?;
    Ok(dice(
        "cambió la política de frecuencia a máximo rendimiento, ahorro y fija, y la restauró",
        format!("{}restaurada a modo {} valor {}", texto, original.modo, original.valor),
    ))
}

fn reloj(ctx: &Ctx) -> R {
    ctx.raiz()?.ajustar_reloj_pared(0).en("RelojParedAjustar(0)")?;
    Ok(dice(
        "pidió una corrección de 0 ppb al reloj de pared (sin cambiar la hora)",
        "aceptada",
    ))
}

fn eventos(ctx: &Ctx) -> R {
    let raiz = ctx.raiz()?;
    let evento = raiz.evento_energia().en("EnergiaEventosObtener")?;
    let pendientes = raiz.eventos_energia().en("EnergiaEventos")?;
    let mut texto = String::new();
    for (bit, nombre) in [
        (evento_energia::BOTON_ENCENDIDO, "botón de encendido"),
        (evento_energia::BOTON_REPOSO, "botón de reposo"),
        (evento_energia::ALARMA_RELOJ, "alarma del reloj"),
        (evento_energia::REANUDADO, "reanudado"),
        (evento_energia::TAPA, "tapa"),
    ] {
        if pendientes & bit != 0 {
            texto.push_str(nombre);
            texto.push_str(", ");
        }
    }
    if texto.is_empty() {
        texto.push_str("ninguno pendiente");
    }
    let info = evento.info().en("ManijaInfo(evento de energía)")?;
    Ok(dice(
        "obtuvo el evento de energía y leyó los eventos pendientes",
        format!("{} (máscara {:#x}); evento id {}", texto.trim_end_matches(", "), pendientes, info.id),
    ))
}
