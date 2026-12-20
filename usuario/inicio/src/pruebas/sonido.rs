//! Servicio de sonido (manejador de Intel HD Audio en modo usuario): se
//! lanza desde el paquete de arranque con `biblioteca::lanzar` (como programa
//! propio o, si comparte grupo de aislamiento con otros manejadores, dentro
//! del `anfitrion`; ver `manejadores`), con una conexión al administrador de
//! aparatos y su propio canal; se listan los
//! controladores, códecs, widgets y pines con su conexión (informe del
//! servicio), las salidas, y se reproduce un tono de un segundo en cada
//! salida conectada. El audio por HDMI/DP se prueba si el monitor está
//! presente; si el servicio dice que no puede sonar sin el manejador de video
//! (D-050), se muestra su explicación completa como «no soportado».
//! Los tonos son suaves (−18 dBFS, volumen a la mitad del recorrido hasta 0 dB).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Error;
use nv::entrada::ProgramaInicial;
use nv::tiempo::Duracion;
use sonido::{Cliente, ErrorSonido, FormatoPcm, NOMBRE_CANAL, Salida, conexion, tipo_salida, tono};

use super::administrador::Prueba as Administrador;
use super::manejadores::Manejadores;
use crate::ctx::Ctx;
use crate::informe::{Falla, Informe, R, dice, exigir};

fn falla(que: &str, e: ErrorSonido) -> Falla {
    Falla::con_error(format!("{}: {}", que, e.texto), e.error)
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    admin: Option<&Administrador>,
    manejadores: &mut Manejadores,
) {
    informe.seccion("sonido (HD Audio)");
    let Some(admin) = admin else {
        informe.probar("Lanzar el servicio de sonido", || {
            Err(Falla::texto("el administrador de aparatos no está corriendo: el servicio de sonido le pide sus controladores a él"))
        });
        return;
    };
    let mut lanzamiento: Option<Cliente> = None;
    informe.probar("Lanzar el servicio de sonido (ProcesoCrear, ProcesoCargar, ProcesoDarManija, ProcesoIniciar)", || {
        lanzar_servicio(ctx, programas, admin, manejadores, &mut lanzamiento)
    });
    let Some(cliente) = lanzamiento else { return };

    let mut informe_texto = String::new();
    informe.probar_con("Controladores, códecs, widgets y pines con su conexión", |detalle| {
        informe_texto = cliente.informe().map_err(|e| falla("INFORME", e))?;
        let mut controladores = 0;
        let mut fallos = 0;
        for linea in informe_texto.lines() {
            if linea.starts_with("controlador ") {
                controladores += 1;
            }
            if linea.starts_with("FALLO:") {
                fallos += 1;
            }
            detalle.push(String::from(linea));
        }
        exigir(controladores > 0, || {
            String::from("el servicio no tomó ningún controlador de audio (ver las líneas FALLO y candidato del informe)")
        })?;
        exigir(fallos == 0, || format!("el servicio anotó {} fallos al arrancar (ver las líneas FALLO del informe)", fallos))?;
        Ok(dice(
            "pidió el informe completo al servicio",
            format!("{} controladores, {} líneas, {} fallos", controladores, informe_texto.lines().count(), fallos),
        ))
    });

    let mut salidas: Vec<Salida> = Vec::new();
    informe.probar_con("Salidas de audio y detección de conexión", |detalle| {
        salidas = cliente.salidas().map_err(|e| falla("LISTAR", e))?;
        for s in &salidas {
            detalle.push(format!(
                "salida {} «{}» ({}): {}, {}, hasta {} canales, volumen {} %{}{}",
                s.id,
                s.nombre(),
                tipo_salida::nombre(s.tipo),
                conexion::nombre(s.conexion),
                if s.utilizable != 0 { "utilizable" } else { "NO utilizable" },
                s.canales_max,
                s.volumen,
                if s.aviso().is_empty() { "" } else { " · " },
                s.aviso()
            ));
        }
        exigir(!salidas.is_empty(), || String::from("el servicio no armó ninguna ruta de salida"))?;
        let conectadas = salidas.iter().filter(|s| s.conectada()).count();
        Ok(dice(
            "pidió la lista de salidas",
            format!("{} salidas, {} conectadas o fijas", salidas.len(), conectadas),
        ))
    });

    informe.probar_con("Suscrito a los eventos de energía (al reanudar vuelve a tomar los controladores)", |detalle| {
        // Solo lee su informe de energía: no reproduce ni toca nada.
        let i = cliente.energia().map_err(|e| falla("ENERGIA", e))?;
        detalle.push(format!(
            "suscrito {}; {} suspensiones y {} reanudaciones recibidas; {} veces volvió a tomar sus controladores; {} fallos al reanudar",
            i.suscrito, i.suspensiones, i.reanudaciones, i.retomados, i.fallidos
        ));
        exigir(i.suscrito == 1, || {
            String::from("el servicio de sonido no oye los eventos de energía (el proceso no recibió el recurso de energía o la central no arrancó): no volvería a tomar los controladores de audio tras dormir o hibernar")
        })?;
        exigir(i.fallidos == 0, || format!("el servicio de sonido falló {} veces al reanudar", i.fallidos))?;
        Ok(dice(
            "pidió al servicio su informe de energía",
            format!("suscrito; {} reanudaciones, {} veces volvió a tomar sus controladores", i.reanudaciones, i.retomados),
        ))
    });

    informe.probar("Volumen y silencio de la primera salida conectada", || {
        let s = salidas
            .iter()
            .find(|s| s.conectada() && s.utilizable != 0)
            .ok_or_else(|| Falla::texto("ninguna salida conectada y utilizable"))?;
        let a = cliente.volumen(s.id, 30).map_err(|e| falla("VOLUMEN(30)", e))?;
        exigir(a == 30, || format!("pidió 30 % y el servicio aplicó {} %", a))?;
        cliente.silencio(s.id, true).map_err(|e| falla("SILENCIO(1)", e))?;
        cliente.silencio(s.id, false).map_err(|e| falla("SILENCIO(0)", e))?;
        cliente.volumen(s.id, 50).map_err(|e| falla("VOLUMEN(50)", e))?;
        Ok(dice(
            format!("fijó el volumen de «{}» a 30 %, la silenció y la dejó sonar, y volvió a 50 %", s.nombre()),
            "aceptado",
        ))
    });

    for s in salidas.iter() {
        let es_hdmi = s.tipo == tipo_salida::HDMI || s.tipo == tipo_salida::DISPLAYPORT;
        if !(s.conectada() || es_hdmi) {
            continue;
        }
        informe.probar_con(&format!("Tono de 1 s en «{}»", s.nombre()), |detalle| tocar(&cliente, s, detalle));
    }
}

fn lanzar_servicio(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    admin: &Administrador,
    manejadores: &mut Manejadores,
    salida: &mut Option<Cliente>,
) -> R {
    let entregado = manejadores.tomar(ctx, programas, Some(admin), NOMBRE_CANAL)?;
    *salida = Some(Cliente::nuevo(entregado.canal));
    Ok(dice(entregado.que, entregado.medido))
}

/// Un tono de 440 Hz de un segundo, a 48 kHz, 16 bits y dos canales.
fn tocar(cliente: &Cliente, s: &Salida, detalle: &mut Vec<String>) -> R {
    let es_hdmi = s.tipo == tipo_salida::HDMI || s.tipo == tipo_salida::DISPLAYPORT;
    let formato = FormatoPcm { frecuencia: 48000, bits: 16, canales: 2 };
    let abrir = nv::tiempo::Instante::ahora();
    let flujo = match cliente.abrir(s.id, formato) {
        Ok(f) => f,
        Err(e) if es_hdmi && s.utilizable == 0 => {
            // El servicio dice por qué no puede: se muestra completo.
            return Err(Falla::con_error(e.texto, Error::NoSoportado));
        }
        Err(e) => return Err(falla("ABRIR", e)),
    };
    detalle.push(format!(
        "flujo {} abierto: {} Hz, {} bits, {} canales; búfer de {} bytes en fragmentos de {}",
        flujo.id, formato.frecuencia, formato.bits, formato.canales, flujo.bytes_bufer, flujo.bytes_fragmento
    ));
    let datos = tono(formato, 440, formato.frecuencia as usize, 125);
    flujo.escribir_todo(&datos, Duracion::desde_s(4)).map_err(|e| falla("ESCRIBIR", e))?;
    let p = flujo.vaciar(Duracion::desde_s(4)).map_err(|e| falla("VACIAR", e))?;
    let duro = abrir.transcurrido();
    detalle.push(format!(
        "reproducidos {} bytes de {} aceptados, {} vacíos del búfer, en {}",
        p.reproducidos, p.aceptados, p.vacios, duro
    ));
    flujo.cerrar().map_err(|e| falla("CERRAR", e))?;
    exigir(p.aceptados == datos.len() as u64, || format!("se aceptaron {} de {} bytes", p.aceptados, datos.len()))?;
    exigir(p.reproducidos >= p.aceptados, || format!("sonaron {} bytes de {} aceptados", p.reproducidos, p.aceptados))?;
    exigir(duro >= Duracion::desde_ms(900), || format!("un segundo de audio terminó en {}: el DMA corre más rápido que el reloj de muestras", duro))?;
    exigir(p.vacios == 0, || format!("el búfer se vació {} veces mientras sonaba el tono", p.vacios))?;
    Ok(dice(
        format!("abrió «{}», escribió 1 s de 440 Hz (48 kHz, 16 bits, estéreo, −18 dBFS), lo vació y cerró el flujo", s.nombre()),
        format!("sonó {} bytes en {}", p.reproducidos, duro),
    ))
}
