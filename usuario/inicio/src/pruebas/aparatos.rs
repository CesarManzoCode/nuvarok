//! Aparatos y plataforma de entrada/salida. Solo se tocan aparatos que no
//! son almacenamiento, USB ni pantalla, y en su configuración solo se escribe lo que ya tenía,
//! ni se les da acceso directo a memoria, ni se reinician. Esta sección va al
//! final porque un acceso a puertos mal permitido mata el proceso.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::asm;
use core::ptr;

use biblioteca as nv;
use nv::interfaz::{InfoAparato, ModoInterrupcion, mapeo, proteccion_base};
use nv::tiempo::Instante;
use nv::{Aparato, Error, Memoria, Puerto};

use super::administrador;
use super::ancla_base::Levantada;
use crate::apoyo::{Mapeo, plazo_ms};
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

/// Clases PCI de almacenamiento, pantalla y USB, que nunca se tocan.
const CLASE_ALMACENAMIENTO: u8 = 0x01;
const CLASE_PANTALLA: u8 = 0x03;
const CLASE_SERIE: u8 = 0x0c;

/// Si el administrador de aparatos está corriendo, el aparato elegido se le
/// pide a él (que llama a `AparatoObtener`) y después se comprueban sus avisos
/// de entrega y devolución; si no, se obtiene directo del núcleo.
pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, mut servicio: Option<&mut administrador::Prueba>) {
    informe.seccion("aparatos y entrada/salida");
    let mut aparatos: Vec<InfoAparato> = Vec::new();
    informe.probar_con("AparatoEnumerar (bus PCI)", |detalle| {
        enumerar(ctx, detalle, &mut aparatos)
    });
    let elegido = elegir(&aparatos).map(|a| a.direccion);
    let titulo = if servicio.is_some() {
        "AparatoObtener (por el administrador de aparatos), configuración, BAR, interrupciones y DMA"
    } else {
        "AparatoObtener, configuración, BAR, interrupciones y DMA"
    };
    informe.probar_con(titulo, |detalle| {
        uno_seguro(ctx, &aparatos, servicio.as_deref(), detalle)
    });
    if let Some(s) = servicio.as_deref_mut() {
        administrador::avisos_de_la_entrega(informe, s, elegido);
        informe.seccion("aparatos y entrada/salida (fin)");
    }
    informe.probar("PantallaObtener (framebuffer del firmware)", || pantalla(ctx));
    informe.probar("PuertosEs (puerto 0x80)", || puertos(ctx));
}

fn direccion(info: &InfoAparato) -> String {
    format!(
        "{:04x}:{:02x}:{:02x}.{}",
        info.direccion >> 16,
        (info.direccion >> 8) & 0xff,
        (info.direccion >> 3) & 0x1f,
        info.direccion & 7
    )
}

fn nombre_clase(clase: u8) -> &'static str {
    match clase {
        0x00 => "antigua",
        0x01 => "almacenamiento",
        0x02 => "red",
        0x03 => "pantalla",
        0x04 => "multimedia",
        0x05 => "memoria",
        0x06 => "puente",
        0x07 => "comunicación",
        0x08 => "sistema",
        0x09 => "entrada",
        0x0c => "bus serie (USB…)",
        0x0d => "inalámbrico",
        0x10 => "cifrado",
        0x11 => "adquisición",
        _ => "otra",
    }
}

fn enumerar(ctx: &Ctx, detalle: &mut Vec<String>, aparatos: &mut Vec<InfoAparato>) -> R {
    let raiz = ctx.raiz()?;
    let inicio = Instante::ahora();
    let mut indice = 0u32;
    loop {
        match Aparato::enumerar(raiz, indice) {
            Ok(info) => aparatos.push(info),
            Err(Error::NoEncontrado) => break,
            Err(e) => return Err(Falla::con_error(format!("AparatoEnumerar({})", indice), e)),
        }
        indice += 1;
        exigir(indice < 1024, || "la enumeración no termina en 1024 aparatos".into())?;
    }
    let tardo = inicio.transcurrido();
    for info in aparatos.iter() {
        let mut bars = String::new();
        for (n, bar) in info.bars.iter().enumerate() {
            if bar.tipo != 0 {
                bars.push_str(&format!(
                    " BAR{}:{}{}K",
                    n,
                    match bar.tipo {
                        1 => "m32 ",
                        2 => "m64 ",
                        3 => "es ",
                        _ => "? ",
                    },
                    bar.tamano / 1024
                ));
            }
        }
        detalle.push(format!(
            "{} {:04x}:{:04x} clase {:02x}{:02x}{:02x} ({}) grupo {} IOMMU {}{} MSI {} MSI-X {}{}",
            direccion(info),
            info.fabricante,
            info.aparato,
            info.clase,
            info.subclase,
            info.interfaz,
            nombre_clase(info.clase),
            info.grupo,
            info.iommu,
            if info.entregado != 0 { " entregado" } else { "" },
            info.vectores_msi,
            info.vectores_msix,
            bars
        ));
    }
    exigir(aparatos.iter().any(|a| a.clase == 0x06), || {
        "el bus no tiene ningún puente (clase 0x06)".into()
    })?;
    let almacenamiento = aparatos.iter().filter(|a| a.clase == CLASE_ALMACENAMIENTO).count();
    Ok(dice(
        "enumeró los aparatos PCI hasta NoEncontrado",
        format!(
            "{} aparatos en {} ({} de almacenamiento, que solo se muestran)",
            aparatos.len(),
            tardo,
            almacenamiento
        ),
    ))
}

/// Un aparato que se puede abrir sin riesgo: de red o multimedia, libre, y
/// sin otro aparato de almacenamiento, pantalla o USB en su grupo de
/// aislamiento.
fn elegir(aparatos: &[InfoAparato]) -> Option<&InfoAparato> {
    aparatos.iter().find(|a| {
        (a.clase == 0x02 || a.clase == 0x04)
            && a.entregado == 0
            && !aparatos.iter().any(|otro| {
                otro.direccion != a.direccion
                    && a.grupo != 0
                    && otro.grupo == a.grupo
                    && matches!(otro.clase, CLASE_ALMACENAMIENTO | CLASE_PANTALLA | CLASE_SERIE)
            })
    })
}

fn uno_seguro(
    ctx: &Ctx,
    aparatos: &[InfoAparato],
    servicio: Option<&administrador::Prueba>,
    detalle: &mut Vec<String>,
) -> R {
    let info = elegir(aparatos).ok_or_else(|| {
        Falla::texto("ningún aparato de red o multimedia libre y aislado de almacenamiento, pantalla y USB: no se toca ninguno")
    })?;
    let raiz = ctx.raiz()?;
    let aparato = match servicio {
        Some(s) => {
            let (aparato, nombre) = s.obtener(info.direccion)?;
            detalle.push(format!("{}: lo entregó el administrador de aparatos como «{}»", direccion(info), nombre));
            aparato
        }
        None => Aparato::obtener(raiz, info.direccion).en("AparatoObtener")?,
    };
    let ids = aparato.config_leer(0, 4).en("AparatoConfigLeer(ids)")?;
    let fabricante = (ids & 0xffff) as u16;
    let dispositivo = (ids >> 16) as u16;
    exigir(fabricante == info.fabricante && dispositivo == info.aparato, || {
        format!(
            "la configuración dice {:04x}:{:04x} y la enumeración {:04x}:{:04x}",
            fabricante, dispositivo, info.fabricante, info.aparato
        )
    })?;
    let clases = aparato.config_leer(8, 4).en("AparatoConfigLeer(clase)")?;
    exigir((clases >> 24) as u8 == info.clase && ((clases >> 16) & 0xff) as u8 == info.subclase, || {
        format!("la configuración dice clase {:#010x}", clases)
    })?;
    let orden = aparato.config_leer(4, 2).en("AparatoConfigLeer(orden)")?;
    detalle.push(format!(
        "{}: ids {:04x}:{:04x}, clase {:02x}{:02x}, registro de orden {:#06x}",
        direccion(info),
        fabricante,
        dispositivo,
        info.clase,
        info.subclase,
        orden
    ));

    // Con `CONFIGURACION` levantada se escriben también los bits del núcleo.
    // Se escribe el mismo valor: la función no nota nada.
    let levantada = Levantada::nueva(raiz, proteccion_base::CONFIGURACION)?;
    aparato.config_escribir(4, 2, orden).en("AparatoConfigEscribir(orden, el mismo valor)")?;
    levantada.bajar()?;
    let despues = aparato.config_leer(4, 2).en("AparatoConfigLeer(orden)")?;
    exigir(despues == orden, || format!("el registro de orden era {:#06x} y quedó en {:#06x}", orden, despues))?;

    // BAR de memoria: se mapea solo lectura y se lee un registro.
    let mut resumen_bar = String::from("sin BAR de memoria");
    for (n, bar) in info.bars.iter().enumerate() {
        if (bar.tipo == 1 || bar.tipo == 2) && bar.tamano >= 4096 {
            let (memoria, tamano) = aparato.bar(n as u32).en("AparatoBar")?;
            let memoria = memoria.ok_or_else(|| {
                Falla::texto(format!("AparatoBar({}) no devolvió memoria para un BAR de memoria", n))
            })?;
            let mapa = Mapeo::de(&memoria, 4096, mapeo::LEER)?;
            // SEGURIDAD: la dirección es de un mapeo propio de lectura de 4 KiB
            // de un BAR de memoria; la lectura de 32 bits está alineada.
            let valor = unsafe { ptr::read_volatile(mapa.direccion() as *const u32) };
            resumen_bar = format!("BAR{} de {} KiB mapeado en solo lectura, registro 0 = {:#010x}", n, tamano / 1024, valor);
            break;
        }
    }

    // Interrupciones: capacidad por modo y una interrupción vinculada a un puerto.
    let mut modos = String::new();
    let mut elegido = None;
    for (modo, nombre) in [
        (ModoInterrupcion::MsiX, "MSI-X"),
        (ModoInterrupcion::Msi, "MSI"),
        (ModoInterrupcion::Linea, "línea"),
    ] {
        let capacidad = aparato.capacidad_interrupciones(modo).en("AparatoCapacidadInterrupciones")?;
        modos.push_str(&format!("{} {}, ", nombre, capacidad));
        if capacidad > 0 && elegido.is_none() {
            elegido = Some((modo, nombre));
        }
    }
    let mut resumen_interrupcion = String::from("sin vectores de interrupción disponibles");
    if let Some((modo, nombre)) = elegido {
        let interrupcion = aparato.interrupcion(modo, 0).en("AparatoInterrupcion")?;
        let puerto = Puerto::crear().en("PuertoCrear")?;
        interrupcion.vincular(&puerto, 0x1417).en("InterrupcionVincular")?;
        match puerto.esperar_uno(plazo_ms(30)) {
            Err(Error::PlazoVencido) => {
                resumen_interrupcion = format!("vector {} vinculado a un puerto; sin disparos en 30 ms", nombre)
            }
            Ok(p) => {
                resumen_interrupcion = format!(
                    "vector {} vinculado a un puerto; llegó un disparo (tipo {})",
                    nombre, p.tipo
                );
                interrupcion.confirmar().en("InterrupcionConfirmar")?;
            }
            Err(e) => return Err(Falla::con_error("PuertoEsperar(interrupción)", e)),
        }
    }

    // DMA: dominio aislado y páginas fijadas, sin dar al aparato acceso de maestro.
    let dominio = aparato.dominio_dma().en("AparatoDominioDma")?;
    let memoria = Memoria::contigua(&dominio, 4096, 0).en("MemoriaContigua")?;
    let mut direcciones = [0u64; 1];
    let _fijacion = dominio
        .fijar(&memoria, 0, 4096, mapeo::LEER | mapeo::ESCRIBIR, nv::interfaz::FIJAR_CONTIGUO, &mut direcciones)
        .en("DominioFijar")?;
    exigir(direcciones[0] != 0 || info.iommu == 0, || {
        "con IOMMU, la dirección de bus de la página fijada es 0".into()
    })?;
    Ok(dice(
        format!("abrió {} ({:04x}:{:04x}, {}) y reescribió su registro de orden con el mismo valor", direccion(info), info.fabricante, info.aparato, nombre_clase(info.clase)),
        format!(
            "ids y clase coinciden; {}; interrupciones: {}{}; DMA: página contigua fijada en la dirección de bus {:#x}",
            resumen_bar,
            modos.trim_end_matches(", "),
            format!(" → {}", resumen_interrupcion),
            direcciones[0]
        ),
    ))
}

fn pantalla(ctx: &Ctx) -> R {
    let (memoria, info) = ctx.raiz()?.pantalla().en("PantallaObtener")?;
    exigir(info.ancho > 0 && info.alto > 0 && info.pixeles_por_linea >= info.ancho, || {
        format!("pantalla incoherente: {}×{} con {} píxeles por línea", info.ancho, info.alto, info.pixeles_por_linea)
    })?;
    let mapa = Mapeo::de(&memoria, 4096, mapeo::LEER)?;
    // SEGURIDAD: lectura alineada de 32 bits dentro de un mapeo propio de solo lectura.
    let pixel = unsafe { ptr::read_volatile(mapa.direccion() as *const u32) };
    let formato = match info.formato {
        0 => "RGB",
        1 => "BGR",
        _ => "máscaras",
    };
    Ok(dice(
        "pidió el framebuffer del firmware y lo mapeó en solo lectura",
        format!(
            "{}×{} ({} píxeles por línea, {}, {} KiB), primer píxel {:#010x}",
            info.ancho,
            info.alto,
            info.pixeles_por_linea,
            formato,
            info.tamano / 1024,
            pixel
        ),
    ))
}

fn puertos(ctx: &Ctx) -> R {
    let raiz = ctx.raiz()?;
    raiz.puertos_es(0x80, 1, true).en("PuertosEs(habilitar)")?;
    let leido: u8;
    // SEGURIDAD: el puerto 0x80 (códigos de diagnóstico del arranque) está
    // habilitado para este proceso y escribir en él no tiene efecto en ningún
    // aparato; leerlo devuelve el último valor o 0xff.
    unsafe {
        asm!(
            "out dx, al",
            in("dx") 0x80u16,
            in("al") 0x5Au8,
            options(nomem, nostack, preserves_flags),
        );
        asm!(
            "in al, dx",
            in("dx") 0x80u16,
            out("al") leido,
            options(nomem, nostack, preserves_flags),
        );
    }
    raiz.puertos_es(0x80, 1, false).en("PuertosEs(deshabilitar)")?;
    Ok(dice(
        "habilitó el puerto 0x80, escribió 0x5a y lo leyó con `out` e `in`, y lo deshabilitó",
        format!("el procesador permitió las dos instrucciones; lectura {:#04x}", leido),
    ))
}
