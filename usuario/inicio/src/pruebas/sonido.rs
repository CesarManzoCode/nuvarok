//! Servicio de sonido (manejador de Intel HD Audio en modo usuario): se
//! lanza desde el paquete de arranque con `biblioteca::lanzar` (como programa
//! propio o, si comparte grupo de aislamiento con otros manejadores, dentro
//! del `anfitrion`; ver `manejadores`), con una conexión al administrador de
//! aparatos y su propio canal; se vuelve a preguntar a los pines, se listan
//! los controladores, códecs, widgets y pines con su conexión (informe del
//! servicio), las salidas y las entradas, se reproduce un tono de un segundo
//! en cada salida conectada (analógicas y HDMI/DP), suenan dos flujos a la vez
//! mezclados y se captura un instante de una entrada (solo se miden los
//! niveles; no se guarda nada). Va después del video, que enciende el audio de
//! la salida HDMI. Los tonos son suaves (−18 dBFS, volumen a la mitad del
//! recorrido hasta 0 dB).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Error;
use nv::entrada::ProgramaInicial;
use nv::tiempo::{Duracion, Instante};
use sonido::{
    Cliente, Entrada, ErrorSonido, Flujo, FormatoPcm, NOMBRE_CANAL, PREDETERMINADA, Salida, conexion, tipo_entrada,
    tipo_salida, tono,
};

use super::administrador::Prueba as Administrador;
use super::manejadores::Manejadores;
use crate::ctx::Ctx;
use crate::informe::{Falla, Informe, R, dice, exigir};

/// −18 dBFS en milésimas de la escala completa.
const AMPLITUD: u32 = 125;

fn falla(que: &str, e: ErrorSonido) -> Falla {
    Falla::con_error(format!("{}: {}", que, e.texto), e.error)
}

fn es_hdmi(s: &Salida) -> bool {
    s.tipo == tipo_salida::HDMI || s.tipo == tipo_salida::DISPLAYPORT
}

fn es_analogica(s: &Salida) -> bool {
    matches!(s.tipo, tipo_salida::LINEA | tipo_salida::ALTAVOZ | tipo_salida::AUDIFONOS)
}

/// Lanza el servicio sin probarlo.
pub fn encender(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    admin: &Administrador,
    manejadores: &mut Manejadores,
) -> Result<Cliente, Falla> {
    let mut lanzamiento = None;
    lanzar_servicio(ctx, programas, admin, manejadores, &mut lanzamiento)?;
    lanzamiento.ok_or_else(|| Falla::texto("no quedó lanzado"))
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    admin: Option<&Administrador>,
    manejadores: &mut Manejadores,
) -> Option<Cliente> {
    informe.seccion("sonido (HD Audio)");
    let Some(admin) = admin else {
        informe.probar("Lanzar el servicio de sonido", || {
            Err(Falla::texto("el administrador de aparatos no está corriendo: el servicio de sonido le pide sus controladores a él"))
        });
        return None;
    };
    let mut lanzamiento: Option<Cliente> = None;
    informe.probar("Lanzar el servicio de sonido (ProcesoCrear, ProcesoCargar, ProcesoDarManija, ProcesoIniciar)", || {
        lanzar_servicio(ctx, programas, admin, manejadores, &mut lanzamiento)
    });
    let Some(cliente) = lanzamiento else { return None };

    informe.probar("Volver a preguntar a cada pin (REVISAR)", || {
        let cambios = cliente.revisar().map_err(|e| falla("REVISAR", e))?;
        Ok(dice(
            "pidió recorrer los códecs nuevos y medir otra vez cada pin",
            format!("{} cambios desde el arranque del servicio", cambios),
        ))
    });

    informe.probar_con("Controladores, códecs, widgets y pines con su conexión", |detalle| {
        let texto = cliente.informe().map_err(|e| falla("INFORME", e))?;
        let mut controladores = 0;
        let mut fallos = 0;
        for linea in texto.lines() {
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
            format!("{} controladores, {} líneas, {} fallos", controladores, texto.lines().count(), fallos),
        ))
    });

    let mut salidas: Vec<Salida> = Vec::new();
    informe.probar_con("Salidas de audio, detección de conexión y predeterminada", |detalle| {
        salidas = cliente.salidas().map_err(|e| falla("LISTAR", e))?;
        for s in &salidas {
            detalle.push(format!(
                "salida {} «{}» ({}): {}, {}, hasta {} canales, volumen {} %{}{}{}",
                s.id,
                s.nombre(),
                tipo_salida::nombre(s.tipo),
                conexion::nombre(s.conexion),
                if s.utilizable != 0 { "utilizable" } else { "NO utilizable" },
                s.canales_max,
                s.volumen,
                if s.predeterminada != 0 { " · predeterminada" } else { "" },
                if s.aviso().is_empty() { "" } else { " · " },
                s.aviso()
            ));
        }
        exigir(!salidas.is_empty(), || String::from("el servicio no armó ninguna ruta de salida"))?;
        let conectadas = salidas.iter().filter(|s| s.conectada()).count();
        let predeterminada = salidas
            .iter()
            .find(|s| s.predeterminada != 0)
            .ok_or_else(|| Falla::texto("ninguna salida quedó como predeterminada"))?;
        Ok(dice(
            "pidió la lista de salidas",
            format!("{} salidas, {} conectadas o fijas; predeterminada «{}»", salidas.len(), conectadas, predeterminada.nombre()),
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

    informe.probar("Volumen y silencio de la salida predeterminada", || {
        let s = salidas
            .iter()
            .find(|s| s.predeterminada != 0)
            .ok_or_else(|| Falla::texto("no hay salida predeterminada"))?;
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

    // Las analógicas conectadas (o, si no hay ninguna, la salida de línea,
    // para que algo analógico suene), las fijas y todas las HDMI/DP.
    let hay_analogica = salidas.iter().any(|s| es_analogica(s) && s.conectada());
    let de_linea = salidas.iter().find(|s| s.tipo == tipo_salida::LINEA && s.utilizable != 0).map(|s| s.id);
    for s in salidas.iter() {
        if !(s.conectada() || es_hdmi(s) || (!hay_analogica && de_linea == Some(s.id))) {
            continue;
        }
        informe.probar_con(&format!("Tono de 1 s en «{}»", s.nombre()), |detalle| tocar(&cliente, s, detalle));
    }

    informe.probar_con("Dos flujos a la vez, mezclados en la salida predeterminada", |detalle| mezclar(&cliente, detalle));

    let mut entradas: Vec<Entrada> = Vec::new();
    informe.probar_con("Entradas de audio", |detalle| {
        entradas = cliente.entradas().map_err(|e| falla("ENTRADAS", e))?;
        for e in &entradas {
            detalle.push(format!(
                "entrada {} «{}» ({}): {}, {}, {} canales, volumen {} %",
                e.id,
                e.nombre(),
                tipo_entrada::nombre(e.tipo),
                conexion::nombre(e.conexion),
                if e.utilizable != 0 { "utilizable" } else { "NO utilizable" },
                e.canales_max,
                e.volumen
            ));
        }
        if entradas.is_empty() {
            return Err(Falla::con_error("ningún códec de esta máquina tiene una ruta de entrada", Error::NoSoportado));
        }
        Ok(dice("pidió la lista de entradas", format!("{} entradas", entradas.len())))
    });

    // La conectada; si no hay ninguna, la primera: mide el silencio del conversor.
    let elegida = entradas
        .iter()
        .find(|e| e.conectada() && e.utilizable != 0)
        .or_else(|| entradas.iter().find(|e| e.utilizable != 0));
    if let Some(e) = elegida {
        informe.probar_con(&format!("Captura de 0,3 s de «{}» (no se guarda)", e.nombre()), |detalle| capturar(&cliente, e, detalle));
    }
    // El servicio queda corriendo: `sistema` recibe una conexión suya.
    Some(cliente)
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
    let formato = FormatoPcm { frecuencia: 48000, bits: 16, canales: 2 };
    let abrir = Instante::ahora();
    let flujo = match cliente.abrir(s.id, formato) {
        Ok(f) => f,
        Err(e) if es_hdmi(s) && s.utilizable == 0 => {
            // El servicio dice por qué no puede: se muestra completo.
            return Err(Falla::con_error(e.texto, Error::NoSoportado));
        }
        Err(e) => return Err(falla("ABRIR", e)),
    };
    detalle.push(format!(
        "flujo {} abierto: {} Hz, {} bits, {} canales; búfer de {} bytes",
        flujo.id, formato.frecuencia, formato.bits, formato.canales, flujo.bytes_bufer
    ));
    let datos = tono(formato, 440, formato.frecuencia as usize, AMPLITUD);
    flujo.escribir_todo(&datos, Duracion::desde_s(4)).map_err(|e| falla("ESCRIBIR", e))?;
    let p = flujo.vaciar(Duracion::desde_s(4)).map_err(|e| falla("VACIAR", e))?;
    let duro = abrir.transcurrido();
    detalle.push(format!(
        "reproducidos {} bytes de {} aceptados, {} vacíos, en {}",
        p.reproducidos, p.aceptados, p.vacios, duro
    ));
    flujo.cerrar().map_err(|e| falla("CERRAR", e))?;
    exigir(p.aceptados == datos.len() as u64, || format!("se aceptaron {} de {} bytes", p.aceptados, datos.len()))?;
    exigir(p.reproducidos >= p.aceptados, || format!("sonaron {} bytes de {} aceptados", p.reproducidos, p.aceptados))?;
    exigir(duro >= Duracion::desde_ms(900), || format!("un segundo de audio terminó en {}: el DMA corre más rápido que el reloj de muestras", duro))?;
    exigir(p.vacios == 0, || format!("el flujo se quedó sin muestras {} veces mientras sonaba el tono", p.vacios))?;
    Ok(dice(
        format!("abrió «{}», escribió 1 s de 440 Hz (48 kHz, 16 bits, estéreo, −18 dBFS), lo vació y cerró el flujo", s.nombre()),
        format!("sonó {} bytes en {}", p.reproducidos, duro),
    ))
}

/// Dos tonos de un segundo a la vez, en formatos distintos: 440 Hz a 48 kHz,
/// 16 bits y estéreo, y 660 Hz a 44,1 kHz, 24 bits y mono, con su volumen al
/// 80 %. La suma no pasa de −18 dBFS.
fn mezclar(cliente: &Cliente, detalle: &mut Vec<String>) -> R {
    let formatos = [
        FormatoPcm { frecuencia: 48000, bits: 16, canales: 2 },
        FormatoPcm { frecuencia: 44100, bits: 24, canales: 1 },
    ];
    let datos = [
        tono(formatos[0], 440, 48000, AMPLITUD / 2),
        tono(formatos[1], 660, 44100, AMPLITUD / 2),
    ];
    let inicio = Instante::ahora();
    let abrir = |f: FormatoPcm| cliente.abrir(PREDETERMINADA, f).map_err(|e| falla("ABRIR en la predeterminada", e));
    let flujos: [Flujo; 2] = [abrir(formatos[0])?, abrir(formatos[1])?];
    let volumen = flujos[1].volumen(80).map_err(|e| falla("VOLUMEN_FLUJO", e))?;
    exigir(volumen == 80, || format!("pidió 80 % para el flujo y el servicio aplicó {} %", volumen))?;

    let plazo = Instante::ahora().mas(Duracion::desde_s(4));
    let mut hechos = [0usize; 2];
    let mut vistos = String::new();
    while hechos[0] < datos[0].len() || hechos[1] < datos[1].len() {
        let mut algo = 0;
        for i in 0..2 {
            if hechos[i] < datos[i].len() {
                let n = flujos[i].escribir(&datos[i][hechos[i]..]).map_err(|e| falla("ESCRIBIR", e))?;
                hechos[i] += n;
                algo += n;
            }
        }
        if algo == 0 {
            // Con los dos búferes llenos ambos están sonando: se ve la mezcla.
            if vistos.is_empty() {
                let texto = cliente.informe().map_err(|e| falla("INFORME", e))?;
                for linea in texto.lines().filter(|l| l.starts_with("mezcla ") || l.starts_with("flujo ")) {
                    vistos.push_str(linea);
                    vistos.push('\n');
                }
            }
            exigir(!plazo.vencido(), || format!("en 4 s se escribieron {} y {} bytes: la mezcla no avanza", hechos[0], hechos[1]))?;
            nv::hilo::dormir(Duracion::desde_ms(4));
        }
    }
    for f in &flujos {
        f.pedir_vaciado().map_err(|e| falla("VACIAR", e))?;
    }
    let mut finales = Vec::new();
    for f in &flujos {
        finales.push(f.vaciar(Duracion::desde_s(4)).map_err(|e| falla("VACIAR", e))?);
    }
    let duro = inicio.transcurrido();
    detalle.extend(vistos.lines().map(String::from));
    for (i, p) in finales.iter().enumerate() {
        detalle.push(format!("flujo {}: reproducidos {} de {} bytes, {} vacíos", i + 1, p.reproducidos, p.aceptados, p.vacios));
    }
    for f in flujos {
        f.cerrar().map_err(|e| falla("CERRAR", e))?;
    }
    for (i, p) in finales.iter().enumerate() {
        exigir(p.reproducidos >= datos[i].len() as u64, || {
            format!("del flujo {} sonaron {} de {} bytes", i + 1, p.reproducidos, datos[i].len())
        })?;
        exigir(p.vacios == 0, || format!("el flujo {} se quedó sin muestras {} veces", i + 1, p.vacios))?;
    }
    exigir(duro >= Duracion::desde_ms(900), || format!("un segundo de audio terminó en {}", duro))?;
    exigir(duro < Duracion::desde_ms(1900), || {
        format!("dos flujos de un segundo tardaron {}: no sonaron a la vez", duro)
    })?;
    Ok(dice(
        "abrió dos flujos en la predeterminada (440 Hz 48 kHz/16/2 y 660 Hz 44,1 kHz/24/1 al 80 %), los escribió a la vez y los vació",
        format!("sonaron juntos en {}", duro),
    ))
}

/// Nivel de una amplitud de 16 bits en décimas de dBFS; `None` si es cero.
fn decimas_dbfs(amplitud: u64) -> Option<i64> {
    if amplitud == 0 {
        return None;
    }
    // log2 con 16 bits de fracción, por cuadrados sucesivos.
    let entero = 63 - amplitud.leading_zeros() as i64;
    let mut m = (u128::from(amplitud) << 32) >> entero;
    let mut log = entero << 16;
    for bit in (0..16).rev() {
        m = (m * m) >> 32;
        if m >= 2u128 << 32 {
            m >>= 1;
            log |= 1 << bit;
        }
    }
    // 20·log10(a / 32768) = 6,0206 · (log2 a − 15).
    Some((log - (15 << 16)) * 60_206 / (1000 << 16))
}

fn nivel(amplitud: u64) -> String {
    match decimas_dbfs(amplitud) {
        Some(d) => format!("{}{}.{} dBFS", if d < 0 { "-" } else { "" }, d.abs() / 10, d.abs() % 10),
        None => String::from("silencio digital (todo ceros)"),
    }
}

fn raiz(v: u64) -> u64 {
    let mut r = 0u64;
    for bit in (0..32).rev() {
        let t = r | (1 << bit);
        if t * t <= v {
            r = t;
        }
    }
    r
}

/// 0,3 s de una entrada a 48 kHz, 16 bits y dos canales: cuánto llegó y sus niveles.
fn capturar(cliente: &Cliente, e: &Entrada, detalle: &mut Vec<String>) -> R {
    let formato = FormatoPcm { frecuencia: 48000, bits: 16, canales: 2 };
    let hacen_falta = 48000 * 3 / 10 * formato.bytes_cuadro();
    let inicio = Instante::ahora();
    let flujo = cliente.abrir_captura(e.id, formato).map_err(|x| falla("ABRIR_CAPTURA", x))?;
    let plazo = Instante::ahora().mas(Duracion::desde_s(3));
    let (mut bytes, mut pico, mut cuadrados, mut muestras, mut perdidos) = (0usize, 0u64, 0u64, 0u64, 0u64);
    while bytes < hacen_falta {
        let l = flujo.leer().map_err(|x| falla("LEER", x))?;
        perdidos = l.perdidos;
        for m in l.muestras.chunks_exact(2) {
            let v = u64::from(i16::from_le_bytes([m[0], m[1]]).unsigned_abs());
            pico = pico.max(v);
            cuadrados += v * v;
            muestras += 1;
        }
        bytes += l.muestras.len();
        if l.muestras.is_empty() {
            exigir(!plazo.vencido(), || format!("en 3 s llegaron {} bytes de {}: la captura no avanza", bytes, hacen_falta))?;
            nv::hilo::dormir(Duracion::desde_ms(10));
        }
    }
    let duro = inicio.transcurrido();
    flujo.cerrar().map_err(|x| falla("CERRAR", x))?;
    let eficaz = raiz(cuadrados / muestras.max(1));
    detalle.push(format!(
        "{} bytes en {}, {} perdidos; pico {}, nivel eficaz {}",
        bytes,
        duro,
        perdidos,
        nivel(pico),
        nivel(eficaz)
    ));
    exigir(perdidos == 0, || format!("se perdieron {} bytes por no leerlos a tiempo", perdidos))?;
    exigir(duro >= Duracion::desde_ms(250), || format!("0,3 s de audio llegaron en {}: el DMA corre más rápido que el reloj de muestras", duro))?;
    Ok(dice(
        format!("capturó de «{}» a 48 kHz, 16 bits y estéreo y midió los niveles sin guardar las muestras", e.nombre()),
        format!("{} bytes en {}, pico {}", bytes, duro, nivel(pico)),
    ))
}
