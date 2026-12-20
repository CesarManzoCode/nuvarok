//! Cargador dinámico: `ProcesoCargar` y `ProcesoDarManija` por separado, y
//! el programa `prueba-dinamica.elf`, enlazado contra `libprueba.so`,
//! arrancado con `biblioteca::lanzar` (el núcleo carga
//! `cargador-dinamico.elf`, que carga el programa y la biblioteca).
//!
//! El programa comprueba desde adentro cada forma de enlace y manda una
//! línea por comprobación por el canal del informe; sus finalizadores y los
//! de la biblioteca anotan `fin programa` y `fin biblioteca`. Esta prueba
//! muestra cada línea, exige que todas digan `bien`, que el código de salida
//! sea 0 y que los finalizadores corran en ese orden (declaración
//! `cargador-dinamico`).

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::{ArgumentosProceso, derechos, papel, senales};
use nv::lanzar::{Archivo, Entrega, lanzar};
use nv::{Canal, Error, Inicio, Proceso};

use crate::apoyo::esperar_senal;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, dice, exigir};

const PROGRAMA: &str = "prueba-dinamica.elf";
const BIBLIOTECA: &str = "libprueba.so";
const INTERPRETE: &str = "cargador-dinamico.elf";
/// Lo que se le da al programa para terminar.
const PLAZO_MS: u64 = 10_000;

/// Crea un proceso vacío para probar las llamadas sueltas.
fn proceso_vacio(ctx: &Ctx, nombre: &str) -> Result<Proceso, Falla> {
    let argumentos = ArgumentosProceso {
        nombre: nombre.as_ptr() as u64,
        largo_nombre: nombre.len() as u64,
        ..Default::default()
    };
    let (proceso, _espacio) = Proceso::crear(ctx.grupo()?, &argumentos).en("ProcesoCrear")?;
    Ok(proceso)
}

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio) {
    informe.seccion("cargador dinámico");

    informe.probar("ProcesoCargar", || {
        let interprete = inicio
            .programa(INTERPRETE)
            .ok_or_else(|| Falla::texto(format!("falta «{INTERPRETE}» en el paquete de arranque")))?;
        let programa = inicio
            .programa(PROGRAMA)
            .ok_or_else(|| Falla::texto(format!("falta «{PROGRAMA}» en el paquete de arranque")))?;
        let proceso = proceso_vacio(ctx, "carga")?;
        let tamano = interprete.tamano().en("MemoriaTamano")?;
        let cargado = proceso.cargar(interprete, 0, tamano).en("ProcesoCargar del cargador dinámico");
        // Un programa con intérprete no lo carga el núcleo: se rechaza.
        let rechazo = proceso.cargar(programa, 0, programa.tamano().en("MemoriaTamano")?).map(|_| ());
        let _ = proceso.terminar(0);
        let cargado = cargado?;
        exigir(rechazo == Err(Error::FormatoInvalido), || {
            format!("cargar «{PROGRAMA}» (pide intérprete) devolvió {rechazo:?} y se esperaba FormatoInvalido")
        })?;
        exigir(cargado.base % 4096 == 0 && cargado.entrada > cargado.base && cargado.tope_pila > cargado.pila, || {
            format!("resultado incoherente: {cargado:?}")
        })?;
        Ok(dice(
            format!("«{INTERPRETE}» en un proceso vacío; «{PROGRAMA}» rechazado (FormatoInvalido)"),
            format!(
                "base {:#x}, imagen {} KiB, entrada {:#x}, pila {:#x}..{:#x}",
                cargado.base,
                cargado.tamano_imagen >> 10,
                cargado.entrada,
                cargado.pila,
                cargado.tope_pila
            ),
        ))
    });

    informe.probar("ProcesoDarManija", || {
        let proceso = proceso_vacio(ctx, "manijas")?;
        let (a, b) = Canal::crear().en("CanalCrear")?;
        let sin_transferir = a.duplicar(derechos::LEER | derechos::ESCRIBIR).en("ManijaDuplicar")?;
        let rechazo = proceso.dar_manija(sin_transferir, derechos::MISMOS).map_err(|(e, _)| e);
        let dada = proceso.dar_manija(b.en_manija(), derechos::MISMOS).map_err(|(e, _)| Falla::con_error("ProcesoDarManija", e));
        // Con el extremo del otro lado en el otro proceso, este sigue abierto.
        let abierto = a.esperar(senales::PAR_CERRADO, 0).is_err();
        let _ = proceso.terminar(0);
        let dada = dada?;
        exigir(rechazo == Err(Error::SinDerechos), || {
            format!("una manija sin TRANSFERIR devolvió {rechazo:?} y se esperaba SinDerechos")
        })?;
        exigir(abierto, || String::from("el par se vio cerrado al mover el extremo"))?;
        Ok(dice("mueve un extremo de canal; sin TRANSFERIR se rechaza (SinDerechos)", format!("manija {dada} en el otro proceso")))
    });

    let mut lanzado: Option<(Proceso, Canal)> = None;
    informe.probar_con("Lanzar un programa dinámico", |detalle| {
        let mut archivos: Vec<Archivo<'_>> = Vec::new();
        for nombre in [PROGRAMA, BIBLIOTECA, INTERPRETE] {
            let memoria = inicio
                .programa(nombre)
                .ok_or_else(|| Falla::texto(format!("falta «{nombre}» en el paquete de arranque")))?;
            archivos.push(Archivo::entero(nombre, memoria).en("MemoriaTamano")?);
        }
        let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
        let extras = vec![Entrega {
            papel: papel::CANAL,
            indice: 0,
            nombre: String::from("informe"),
            manija: suyo.en_manija(),
        }];
        let resultado = lanzar(ctx.grupo()?, "prueba-dinamica", &archivos[0], &archivos, extras)
            .map_err(|f| Falla::con_error(format!("{}: {}", f.paso, f.detalle), f.error))?;
        detalle.push(format!(
            "el núcleo cargó «{}» en {:#x} (entrada {:#x}); el mensaje inicial lleva {} manijas",
            resultado.interprete.as_deref().unwrap_or(PROGRAMA),
            resultado.cargado.base,
            resultado.cargado.entrada,
            resultado.manijas
        ));
        exigir(resultado.interprete.as_deref() == Some(INTERPRETE), || {
            format!("el intérprete fue {:?} y se esperaba «{INTERPRETE}»", resultado.interprete)
        })?;
        lanzado = Some((resultado.proceso, nuestro));
        Ok(dice(
            format!("«{PROGRAMA}» con «{BIBLIOTECA}» por «{INTERPRETE}»"),
            "proceso arrancado",
        ))
    });

    let Some((proceso, canal)) = lanzado else { return };
    let mut lineas: Vec<String> = Vec::new();
    informe.probar_con("Programa dinámico: comprobaciones de adentro", |detalle| {
        let fin = esperar_senal(&proceso, senales::TERMINADO, PLAZO_MS);
        // Lo que haya mandado, aunque no haya terminado.
        while let Ok(mensaje) = canal.leer() {
            lineas.push(String::from_utf8_lossy(&mensaje.datos).into_owned());
        }
        fin.map_err(|e| Falla::con_error(format!("no terminó en {PLAZO_MS} ms"), e))?;
        let codigo = proceso.codigo_salida().en("ObjetoLeerPropiedad(CODIGO_SALIDA)")?;
        let mut bien = 0;
        let mut fallas: Vec<String> = Vec::new();
        for linea in lineas.iter().filter(|l| l.contains('|')) {
            let mut partes = linea.splitn(3, '|');
            let estado = partes.next().unwrap_or("");
            let nombre = partes.next().unwrap_or("");
            let texto = partes.next().unwrap_or("");
            detalle.push(format!("{estado}: {nombre} → {texto}"));
            if estado == "bien" {
                bien += 1;
            } else {
                fallas.push(String::from(nombre));
            }
        }
        exigir(codigo == 0 && fallas.is_empty() && bien > 0, || {
            if bien == 0 && fallas.is_empty() {
                format!("el programa terminó con código {codigo} sin mandar comprobaciones (si es negativo, es el error del cargador; su detalle está en la consola)")
            } else {
                format!("código de salida {codigo}; fallaron: {}", fallas.join(", "))
            }
        })?;
        Ok(dice("GOT, PLT, datos, símbolos del programa, IRELATIVE, IFUNC, iniciadores, TLS, RELRO y W^X", format!("{bien} comprobaciones bien, código 0")))
    });

    informe.probar("Finalizadores del programa y de la biblioteca", || {
        let finales: Vec<&str> = lineas.iter().filter(|l| l.starts_with("fin ")).map(String::as_str).collect();
        exigir(finales == ["fin programa", "fin biblioteca"], || {
            format!("se anotó {finales:?} y se esperaba [\"fin programa\", \"fin biblioteca\"]")
        })?;
        Ok(dice("DT_FINI_ARRAY tras volver principal", "programa y después biblioteca"))
    });
}
