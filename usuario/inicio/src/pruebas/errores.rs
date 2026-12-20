//! Errores de hardware: contadores de memoria (ECC por canal y DIMM), de los
//! demás bancos de machine check y de PCIe; estado AER de cada puerto raíz y
//! suscripción a los avisos. Todo es lectura: no se escribe ningún registro
//! de ningún aparato y no se toca almacenamiento.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::{ContadoresErrores, EstadoAer, InfoAparato, TipoRecurso, error_memoria, interrupcion_aer, paquete};
use nv::{Aparato, Error, Puerto, Recurso};

use crate::apoyo::plazo_ms;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

const CLAVE_MEMORIA: u64 = 0x4552_524d;
const CLAVE_PCIE: u64 = 0x4552_5250;
const PUERTO_RAIZ: u8 = 0x4;

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("errores de hardware (memoria, machine check y PCIe)");
    let recurso = match ctx.raiz().and_then(|r| r.derivar(TipoRecurso::ErroresHardware).en("RecursoDerivar(ErroresHardware)")) {
        Ok(r) => Some(r),
        Err(f) => {
            informe.probar("RecursoDerivar(ErroresHardware)", || Err(f));
            None
        }
    };
    let Some(recurso) = recurso else { return };
    informe.probar_con("ErroresContadores (ECC, bancos y AER)", |detalle| contadores(&recurso, detalle));
    informe.probar_con("ErroresAer (estado AER de cada puerto raíz)", |detalle| puertos(ctx, &recurso, detalle));
    informe.probar("ErroresSuscribir y AparatoEventos (avisos de errores)", || suscribir(ctx, &recurso));
    informe.probar("ErroresContadores con un recurso de otra parte", || {
        let otro = ctx.raiz()?.derivar(TipoRecurso::Reloj).en("RecursoDerivar(Reloj)")?;
        match otro.contadores_errores() {
            Err(Error::SinDerechos) => Ok(dice("con un recurso Reloj", "SinDerechos")),
            r => Err(Falla::texto(format!("con un recurso Reloj devolvió {:?} y debía ser SinDerechos", r.map(|_| ())))),
        }
    });
    informe.probar("ErroresAer de una dirección sin aparato", || {
        // Segmento 0xFFFF, bus 0xFF, dispositivo 31, función 7: no existe.
        match recurso.estado_aer(0xFFFF_FFFF) {
            Err(Error::NoEncontrado) | Err(Error::ArgumentoInvalido) => Ok(dice("ffff:ff:1f.7", "NoEncontrado")),
            r => Err(Falla::texto(format!("devolvió {:?}", r.map(|e| e.direccion)))),
        }
    });
}

fn nombre_ecc(ecc: u32) -> &'static str {
    match ecc {
        error_memoria::ECC_NO => "la memoria NO tiene ECC (sus errores no se detectan)",
        error_memoria::ECC_SI => "memoria con ECC",
        error_memoria::ECC_PARCIAL => "ECC solo en parte de los canales",
        _ => "ECC desconocido",
    }
}

fn contadores(recurso: &Recurso, detalle: &mut Vec<String>) -> R {
    let c: ContadoresErrores = recurso.contadores_errores().en("ErroresContadores")?;
    detalle.push(format!(
        "{}; {} canales de memoria, {} bancos de machine check ({}), {} CPU configuradas, interrupción de machine check {}",
        nombre_ecc(c.ecc),
        c.canales,
        c.bancos,
        if c.smca != 0 { "SMCA" } else { "sin SMCA" },
        c.cpus_configuradas,
        if c.interrupcion_mca != 0 { "sí" } else { "no (solo sondeo)" }
    ));
    for (n, canal) in c.canal.iter().enumerate().take(error_memoria::MAX_CANALES) {
        if canal.en_uso == 0 {
            continue;
        }
        let ultima = if canal.ultima_direccion == error_memoria::SIN_DIRECCION {
            String::from("sin dirección")
        } else {
            format!("última {:#x}", canal.ultima_direccion)
        };
        detalle.push(format!(
            "canal {}: ECC {}; corregidos {}/{}, diferidos {}/{}, no corregidos {}/{} (DIMM 0/1), sin DIMM {}, {}",
            n,
            canal.ecc,
            canal.corregidos[0],
            canal.corregidos[1],
            canal.diferidos[0],
            canal.diferidos[1],
            canal.no_corregidos[0],
            canal.no_corregidos[1],
            canal.sin_dimm,
            ultima
        ));
    }
    detalle.push(format!(
        "otros bancos: corregidos {}, diferidos {}, no corregidos {}; sondeos {}, interrupciones {}, perdidos {}",
        c.otros_corregidos, c.otros_diferidos, c.otros_no_corregidos, c.sondeos, c.interrupciones, c.perdidos
    ));
    detalle.push(format!(
        "PCIe: {} puertos atendidos ({}); corregibles {}, no fatales {}, fatales {}, recuperados {}, perdidos {}",
        c.puertos_aer,
        if c.aer_nativo != 0 { "control por _OSC" } else { "el firmware no cedió AER" },
        c.aer_corregibles,
        c.aer_no_fatales,
        c.aer_fatales,
        c.aer_recuperados,
        c.aer_perdidos
    ));
    exigir(c.ecc <= error_memoria::ECC_PARCIAL, || format!("estado de ECC {} fuera de rango", c.ecc))?;
    exigir(c.cpus_configuradas > 0, || "ninguna CPU tiene el machine check configurado".into())?;
    exigir(c.sondeos > 0, || "el sondeo de machine check no corrió ni una vez".into())?;
    Ok(dice("leyó los contadores", nombre_ecc(c.ecc)))
}

fn direccion(d: u32) -> String {
    format!("{:04x}:{:02x}:{:02x}.{}", d >> 16, (d >> 8) & 0xff, (d >> 3) & 0x1f, d & 7)
}

fn puertos(ctx: &Ctx, recurso: &Recurso, detalle: &mut Vec<String>) -> R {
    let raiz = ctx.raiz()?;
    let mut aparatos: Vec<InfoAparato> = Vec::new();
    for indice in 0..1024u32 {
        match Aparato::enumerar(raiz, indice) {
            Ok(info) => aparatos.push(info),
            Err(Error::NoEncontrado) => break,
            Err(e) => return Err(Falla::con_error(format!("AparatoEnumerar({})", indice), e)),
        }
    }
    let mut raices = 0;
    let mut con_aer = 0;
    for info in aparatos.iter().filter(|a| a.clase == 0x06 && a.subclase == 0x04) {
        let e: EstadoAer = recurso.estado_aer(info.direccion).en("ErroresAer")?;
        exigir(e.direccion == info.direccion, || format!("ErroresAer devolvió la dirección {}", direccion(e.direccion)))?;
        if e.tipo_puerto != PUERTO_RAIZ {
            continue;
        }
        raices += 1;
        if e.presente == 0 {
            detalle.push(format!("{} {:04x}:{:04x}: puerto raíz sin AER", direccion(info.direccion), info.fabricante, info.aparato));
            continue;
        }
        con_aer += 1;
        detalle.push(format!(
            "{} {:04x}:{:04x}: {}, {}; no corregibles {:#x} (máscara {:#x}, severidad {:#x}), corregibles {:#x} (máscara {:#x}), comando de raíz {:#x}, estado de raíz {:#x}, origen {:#x}; vistos {}/{}/{}, recuperados {}, perdidos {}",
            direccion(info.direccion),
            info.fabricante,
            info.aparato,
            if e.nativo != 0 { "lo atiende el núcleo" } else { "lo atiende el firmware" },
            match e.interrupcion {
                interrupcion_aer::MSI => "MSI",
                interrupcion_aer::MSIX => "MSI-X",
                interrupcion_aer::SONDEO => "sondeo",
                _ => "sin interrupción",
            },
            e.no_corregibles,
            e.mascara_no_corregibles,
            e.severidad,
            e.corregibles,
            e.mascara_corregibles,
            e.raiz_comando,
            e.raiz_estado,
            e.fuente,
            e.corregibles_vistos,
            e.no_fatales_vistos,
            e.fatales_vistos,
            e.recuperaciones,
            e.perdidas
        ));
        if e.nativo != 0 && e.interrupcion != interrupcion_aer::NINGUNA {
            exigir(e.raiz_comando & 0b111 == 0b111, || {
                format!("{} lo atiende el núcleo y su comando de raíz es {:#x}", direccion(info.direccion), e.raiz_comando)
            })?;
        }
    }
    exigir(raices > 0, || "ningún puerto raíz PCIe".into())?;
    Ok(dice("leyó el estado AER", format!("{} puertos raíz, {} con AER", raices, con_aer)))
}

fn suscribir(ctx: &Ctx, recurso: &Recurso) -> R {
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let generacion = recurso.suscribir_errores(&puerto, CLAVE_MEMORIA).en("ErroresSuscribir")?;
    exigir(generacion >> 63 == 0, || format!("generación {:#x} con el bit 63", generacion))?;
    let aparatos = ctx.raiz()?.derivar(TipoRecurso::Aparatos).en("RecursoDerivar(Aparatos)")?;
    Aparato::suscribir_eventos(&aparatos, &puerto, CLAVE_PCIE).en("AparatoEventos")?;
    // Sin errores nuevos no debe llegar nada; lo que llegue debe ser un aviso
    // de memoria o de error de PCIe bien formado (un error real de ahora).
    let mut reales = Vec::new();
    loop {
        match puerto.esperar_uno(plazo_ms(50)) {
            Err(Error::PlazoVencido) => break,
            Ok(p) => {
                let memoria = p.clave == CLAVE_MEMORIA && p.tipo == paquete::ERROR_MEMORIA;
                let pcie = p.clave == CLAVE_PCIE && p.tipo == paquete::APARATO;
                exigir(memoria || pcie, || format!("llegó un paquete inesperado: clave {:#x}, tipo {}", p.clave, p.tipo))?;
                reales.push(format!("{:x?}", p.datos));
                exigir(reales.len() < 64, || "llegan avisos sin parar".into())?;
            }
            Err(e) => return Err(Falla::con_error("PuertoEsperar", e)),
        }
    }
    if reales.is_empty() {
        Ok(dice("suscribió a memoria y a aparatos", format!("generación {}; sin avisos en 50 ms (no hubo errores)", generacion)))
    } else {
        Ok(dice("suscribió a memoria y a aparatos", format!("generación {}; llegaron avisos reales: {}", generacion, reales.join("; "))))
    }
}
