//! Comunicación: canales con bytes y manijas, CanalLlamar, puertos con
//! esperas asíncronas en sus cuatro modos, eventos, pares de eventos y espera
//! sobre varios objetos.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::canal::Adjunto;
use nv::hilo;
use nv::interfaz::{
    ElementoEspera, MAX_BYTES_MENSAJE, ManijaEnMensaje, MANIJA_DUPLICAR, MANIJA_MOVER, TipoObjeto,
    derechos, modo_espera, paquete, senales,
};
use nv::llamada;
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Evento, Manija, ParEventos, Puerto};

use crate::apoyo::{plazo_ms, unir};
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

pub fn ejecutar(informe: &mut Informe) {
    informe.seccion("comunicación");
    informe.probar("Canal: bytes, mensaje grande y par cerrado", canal_bytes);
    informe.probar("Canal: ida y vuelta entre dos hilos", canal_eco);
    informe.probar("Canal: manijas duplicadas con menos derechos", manijas_duplicadas);
    informe.probar("Canal: manijas movidas", manijas_movidas);
    informe.probar("Canal: tipo esperado y todo o nada", manijas_todo_o_nada);
    informe.probar("CanalLlamar (petición y respuesta)", llamar);
    informe.probar("Puerto: paquetes de usuario", paquetes_usuario);
    informe.probar("Puerto: espera asíncrona UNA_VEZ", modo_una_vez);
    informe.probar("Puerto: espera asíncrona NIVEL", modo_nivel);
    informe.probar("Puerto: espera asíncrona BORDE", modo_borde);
    informe.probar("Puerto: espera asíncrona ACTIVIDAD", modo_actividad);
    informe.probar("Puerto: cancelar una espera asíncrona", cancelar_espera);
    informe.probar("Evento: señalar, limpiar y esperar", eventos);
    informe.probar("ParEventos: señalar al otro extremo", par_de_eventos);
    informe.probar("ObjetoEsperarVarios", esperar_varios);
}

fn canal_bytes() -> R {
    let (a, b) = Canal::crear().en("CanalCrear")?;
    exigir(b.leer().err() == Some(Error::DebeEsperar), || {
        "leer de un canal vacío no devolvió DebeEsperar".into()
    })?;
    a.escribir(b"uno").en("CanalEscribir")?;
    a.escribir(b"").en("CanalEscribir(vacío)")?;
    a.escribir(b"tres bytes mas").en("CanalEscribir")?;
    let orden = [b"uno".to_vec(), Vec::new(), b"tres bytes mas".to_vec()];
    for (i, esperado) in orden.iter().enumerate() {
        let mensaje = b.esperar_mensaje(plazo_ms(500)).en("CanalLeer")?;
        exigir(&mensaje.datos == esperado, || {
            format!("el mensaje {} llegó como {:?}", i, mensaje.datos)
        })?;
    }
    let grande: Vec<u8> = (0..MAX_BYTES_MENSAJE).map(|i| (i % 251) as u8).collect();
    let inicio = Instante::ahora();
    a.escribir(&grande).en("CanalEscribir(máximo)")?;
    let recibido = b.esperar_mensaje(plazo_ms(1000)).en("CanalLeer(máximo)")?;
    let tardo = inicio.transcurrido();
    exigir(recibido.datos == grande, || {
        format!("el mensaje de {} bytes llegó con {} bytes o cambiado", grande.len(), recibido.datos.len())
    })?;
    let mut mas = grande.clone();
    mas.push(0);
    let rechazo = match a.escribir(&mas) {
        Ok(()) => return Err(Falla::texto("se aceptó un mensaje de más del máximo")),
        Err(e) => e,
    };
    drop(a);
    let senal = b.esperar(senales::PAR_CERRADO, plazo_ms(200)).en("ObjetoEsperar(PAR_CERRADO)")?;
    exigir(senal & senales::PAR_CERRADO != 0, || "no vio PAR_CERRADO".into())?;
    let escritura = b.escribir(b"nadie");
    exigir(escritura == Err(Error::ParCerrado), || {
        format!("escribir con el par cerrado devolvió {:?}", escritura)
    })?;
    Ok(dice(
        "3 mensajes en orden (uno vacío), 64 KiB exactos, uno de más y cerrar un extremo",
        format!(
            "64 KiB ida y llegada en {}; de más: {} ({}); escribir tras cerrar: ParCerrado",
            tardo,
            format!("{:?}", rechazo),
            rechazo.nombre()
        ),
    ))
}

fn canal_eco() -> R {
    const RONDAS: usize = 500;
    let (a, b) = Canal::crear().en("CanalCrear")?;
    let eco = hilo::lanzar("eco", move || {
        for _ in 0..RONDAS {
            let mensaje = match b.esperar_mensaje(plazo_ms(2000)) {
                Ok(m) => m,
                Err(_) => return -1,
            };
            if b.escribir(&mensaje.datos).is_err() {
                return -2;
            }
        }
        0
    })
    .en("HiloCrear")?;
    let inicio = Instante::ahora();
    for i in 0..RONDAS {
        let texto = format!("mensaje {}", i);
        a.escribir(texto.as_bytes()).en("CanalEscribir")?;
        let vuelta = a.esperar_mensaje(plazo_ms(2000)).en("CanalLeer")?;
        exigir(vuelta.datos == texto.as_bytes(), || {
            format!("la ronda {} volvió como {:?}", i, String::from_utf8_lossy(&vuelta.datos))
        })?;
    }
    let total = inicio.transcurrido();
    let codigo = unir(eco, 2000)?;
    exigir(codigo == 0, || format!("el hilo del eco salió con {}", codigo))?;
    Ok(dice(
        format!("{} mensajes de ida y vuelta entre dos hilos", RONDAS),
        format!("{} por ida y vuelta", Duracion::desde_ns(total.como_ns() / RONDAS as u64)),
    ))
}

fn manijas_duplicadas() -> R {
    let (a, b) = Canal::crear().en("CanalCrear")?;
    let evento = Evento::crear().en("EventoCrear")?;
    let permitido = derechos::ESPERAR | derechos::LEER_PROPIEDADES;
    a.escribir_duplicando(
        b"con una copia",
        &[Adjunto { manija: evento.manija(), derechos: permitido }],
    )
    .en("CanalEscribir(duplicando)")?;
    evento.info().en("ManijaInfo(original)")?;
    let mensaje = b.esperar_mensaje(plazo_ms(500)).en("CanalLeer")?;
    exigir(mensaje.manijas.len() == 1, || {
        format!("llegaron {} manijas y debía llegar 1", mensaje.manijas.len())
    })?;
    let recibida = &mensaje.manijas[0];
    exigir(recibida.tipo == Some(TipoObjeto::Evento), || {
        format!("la manija llegó como {:?}", recibida.tipo)
    })?;
    exigir(recibida.derechos & derechos::SENALAR == 0, || {
        format!("la copia llegó con derechos {:#x}, que incluyen SENALAR", recibida.derechos)
    })?;
    let rechazo = recibida.manija.senalar(0, senales::SENALADO);
    exigir(rechazo == Err(Error::SinDerechos), || {
        format!("señalar con la copia sin SENALAR devolvió {:?}", rechazo)
    })?;
    evento.activar().en("ObjetoSenalar")?;
    let visto = recibida.manija.esperar(senales::SENALADO, plazo_ms(200)).en("ObjetoEsperar")?;
    exigir(visto & senales::SENALADO != 0, || "la copia no vio al original señalado".into())?;
    Ok(dice(
        "envió una copia de un evento con solo ESPERAR y LEER_PROPIEDADES",
        format!(
            "llegó con derechos {:#x}; señalar se rechaza (SinDerechos) y esperar ve al original",
            recibida.derechos
        ),
    ))
}

fn manijas_movidas() -> R {
    let (a, b) = Canal::crear().en("CanalCrear")?;
    let evento = Evento::crear().en("EventoCrear")?;
    let observador = evento.duplicar_igual().en("ManijaDuplicar")?;
    a.escribir_moviendo(b"se va", vec![Manija::from(evento)])
        .en("CanalEscribir(moviendo)")?;
    let mensaje = b.esperar_mensaje(plazo_ms(500)).en("CanalLeer")?;
    exigir(mensaje.manijas.len() == 1, || {
        format!("llegaron {} manijas y debía llegar 1", mensaje.manijas.len())
    })?;
    mensaje.manijas[0].manija.senalar(0, senales::SENALADO).en("ObjetoSenalar(recibida)")?;
    let visto = observador.esperar(senales::SENALADO, plazo_ms(200)).en("ObjetoEsperar")?;
    exigir(visto & senales::SENALADO != 0, || "el original no vio la señal de la manija movida".into())?;
    Ok(dice(
        "movió un evento por un canal y lo señaló desde el otro lado",
        "la manija recibida actúa sobre el mismo objeto que vio la copia retenida",
    ))
}

fn manijas_todo_o_nada() -> R {
    let (a, b) = Canal::crear().en("CanalCrear")?;
    let evento = Evento::crear().en("EventoCrear")?;
    // Tipo esperado equivocado: el núcleo debe rechazar el envío.
    let equivocada = [ManijaEnMensaje {
        manija: evento.en_bruto(),
        operacion: MANIJA_DUPLICAR,
        derechos: derechos::MISMOS,
        tipo: TipoObjeto::Canal as u32,
    }];
    let rechazo_tipo = llamada::canal_escribir(a.en_bruto(), b"x", &equivocada);
    exigir(rechazo_tipo == Err(Error::TipoIncorrecto), || {
        format!("enviar con el tipo esperado equivocado devolvió {:?}", rechazo_tipo)
    })?;
    // Una buena y una inventada: no debe viajar ninguna.
    let mezcla = [
        ManijaEnMensaje {
            manija: evento.en_bruto(),
            operacion: MANIJA_MOVER,
            derechos: derechos::MISMOS,
            tipo: 0,
        },
        ManijaEnMensaje {
            manija: 0x7fff_fff0,
            operacion: MANIJA_MOVER,
            derechos: derechos::MISMOS,
            tipo: 0,
        },
    ];
    let rechazo_mezcla = llamada::canal_escribir(a.en_bruto(), b"y", &mezcla);
    exigir(rechazo_mezcla.is_err(), || "se envió un mensaje con una manija inventada".into())?;
    evento.info().en("ManijaInfo (la buena debe seguir siendo nuestra)")?;
    exigir(b.leer().err() == Some(Error::DebeEsperar), || {
        "algo llegó al canal pese a que el envío falló".into()
    })?;
    // Duplicar sin el derecho DUPLICAR.
    let sin_duplicar = evento.duplicar(derechos::ESPERAR).en("ManijaDuplicar")?;
    let rechazo_derecho = a.escribir_duplicando(b"z", &[Adjunto::igual(&sin_duplicar)]);
    exigir(rechazo_derecho == Err(Error::SinDerechos), || {
        format!("enviar copia de una manija sin DUPLICAR devolvió {:?}", rechazo_derecho)
    })?;
    Ok(dice(
        "tipo esperado equivocado, una manija inventada junto a una buena y una copia sin DUPLICAR",
        format!(
            "{:?}; {:?} sin que viaje ninguna; {:?}",
            rechazo_tipo.err(),
            rechazo_mezcla.err(),
            rechazo_derecho.err()
        ),
    ))
}

fn llamar() -> R {
    const LLAMADAS: usize = 200;
    let (cliente, servidor) = Canal::crear().en("CanalCrear")?;
    let hilo_servidor = hilo::lanzar("servidor", move || {
        loop {
            let peticion = match servidor.esperar_peticion(plazo_ms(3000)) {
                Ok(p) => p,
                Err(_) => return -1,
            };
            if peticion.datos == b"fin" {
                return match servidor.responder(peticion.id, b"adios") {
                    Ok(()) => 0,
                    Err(_) => -2,
                };
            }
            if peticion.datos == b"evento" {
                let evento = match Evento::crear() {
                    Ok(e) => e,
                    Err(_) => return -3,
                };
                if servidor
                    .responder_con_manijas(peticion.id, b"con evento", vec![Manija::from(evento)])
                    .is_err()
                {
                    return -4;
                }
                continue;
            }
            let mut vuelta = peticion.datos.clone();
            vuelta.reverse();
            if servidor.responder(peticion.id, &vuelta).is_err() {
                return -5;
            }
        }
    })
    .en("HiloCrear")?;
    let inicio = Instante::ahora();
    for i in 0..LLAMADAS {
        let texto = format!("petición número {}", i);
        let respuesta = cliente.llamar(texto.as_bytes(), plazo_ms(2000)).en("CanalLlamar")?;
        let mut esperado = texto.into_bytes();
        esperado.reverse();
        exigir(respuesta.datos == esperado, || {
            format!("la llamada {} respondió {:?}", i, String::from_utf8_lossy(&respuesta.datos))
        })?;
    }
    let total = inicio.transcurrido();
    let con_manija = cliente.llamar(b"evento", plazo_ms(2000)).en("CanalLlamar(manijas)")?;
    exigir(
        con_manija.manijas.len() == 1 && con_manija.manijas[0].tipo == Some(TipoObjeto::Evento),
        || format!("la respuesta con manija trajo {} manijas", con_manija.manijas.len()),
    )?;
    cliente.llamar(b"fin", plazo_ms(2000)).en("CanalLlamar(fin)")?;
    let codigo = unir(hilo_servidor, 2000)?;
    exigir(codigo == 0, || format!("el servidor salió con {}", codigo))?;
    let (solo, _par) = Canal::crear().en("CanalCrear")?;
    let inicio_vacio = Instante::ahora();
    let sin_servidor = solo.llamar(b"nadie", plazo_ms(20));
    let espera = inicio_vacio.transcurrido();
    exigir(sin_servidor.as_ref().err() == Some(&Error::PlazoVencido), || {
        format!("llamar sin servidor devolvió {:?}", sin_servidor.as_ref().err())
    })?;
    Ok(dice(
        format!("{} llamadas con respuesta, una con manija en la respuesta y una sin servidor", LLAMADAS),
        format!(
            "{} por llamada; sin servidor PlazoVencido a los {}",
            Duracion::desde_ns(total.como_ns() / LLAMADAS as u64),
            espera
        ),
    ))
}

fn paquetes_usuario() -> R {
    let puerto = Puerto::crear().en("PuertoCrear")?;
    for i in 0..5u64 {
        puerto.encolar_usuario(0x100 + i, [i, i * 2, i * 3, i * 4]).en("PuertoEncolar")?;
    }
    let paquetes = puerto.esperar_varios(8, plazo_ms(200)).en("PuertoEsperar")?;
    exigir(paquetes.len() == 5, || format!("llegaron {} paquetes y debían ser 5", paquetes.len()))?;
    for (i, p) in paquetes.iter().enumerate() {
        let i = i as u64;
        exigir(
            p.tipo == paquete::USUARIO && p.clave == 0x100 + i && p.datos == [i, i * 2, i * 3, i * 4],
            || format!("el paquete {} llegó cambiado: {:?}", i, p),
        )?;
    }
    let vacio = puerto.esperar_uno(plazo_ms(10));
    exigir(vacio.as_ref().err() == Some(&Error::PlazoVencido), || {
        format!("esperar en un puerto vacío devolvió {:?}", vacio.as_ref().err())
    })?;
    Ok(dice(
        "encoló 5 paquetes de usuario y los sacó de una vez",
        "5 paquetes en orden con clave y datos intactos; el puerto vacío vence",
    ))
}

/// Saca de un puerto todos los paquetes que lleguen en `ms` milisegundos.
fn vaciar(puerto: &Puerto, ms: u64) -> Result<Vec<nv::interfaz::Paquete>, Falla> {
    let mut sacados = Vec::new();
    loop {
        match puerto.esperar_uno(plazo_ms(ms)) {
            Ok(p) => sacados.push(p),
            Err(Error::PlazoVencido) => return Ok(sacados),
            Err(e) => return Err(Falla::con_error("PuertoEsperar", e)),
        }
        exigir(sacados.len() < 1000, || "el puerto no deja de entregar paquetes".into())?;
    }
}

fn modo_una_vez() -> R {
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let evento = Evento::crear().en("EventoCrear")?;
    puerto
        .observar(&evento, 0x11, senales::SENALADO, modo_espera::UNA_VEZ)
        .en("ObjetoEsperarAsincrono")?;
    exigir(vaciar(&puerto, 5)?.is_empty(), || "llegó un paquete sin señalar el evento".into())?;
    evento.activar().en("ObjetoSenalar")?;
    let primeros = vaciar(&puerto, 50)?;
    exigir(primeros.len() == 1 && primeros[0].clave == 0x11 && primeros[0].tipo == paquete::SENAL, || {
        format!("tras señalar llegaron {} paquetes", primeros.len())
    })?;
    evento.desactivar().en("ObjetoSenalar")?;
    evento.activar().en("ObjetoSenalar")?;
    let despues = vaciar(&puerto, 30)?;
    exigir(despues.is_empty(), || {
        format!("una espera UNA_VEZ entregó {} paquetes más", despues.len())
    })?;
    Ok(dice(
        "observó un evento en modo UNA_VEZ y lo señaló dos veces",
        "1 paquete SENAL con la clave pedida; la segunda activación no entrega nada",
    ))
}

fn modo_nivel() -> R {
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let evento = Evento::crear().en("EventoCrear")?;
    puerto
        .observar(&evento, 0x22, senales::SENALADO, modo_espera::NIVEL)
        .en("ObjetoEsperarAsincrono")?;
    evento.activar().en("ObjetoSenalar")?;
    let mut recibidos = 0;
    for _ in 0..3 {
        let p = puerto.esperar_uno(plazo_ms(100)).en("PuertoEsperar(NIVEL)")?;
        exigir(p.clave == 0x22, || format!("clave {:#x}", p.clave))?;
        recibidos += 1;
    }
    evento.desactivar().en("ObjetoSenalar")?;
    let restos = vaciar(&puerto, 20)?;
    exigir(restos.len() <= 2, || {
        format!("tras limpiar la señal seguían llegando paquetes: {}", restos.len())
    })?;
    let mas = vaciar(&puerto, 30)?;
    exigir(mas.is_empty(), || format!("con la señal limpia llegaron {} paquetes", mas.len()))?;
    Ok(dice(
        "observó un evento en modo NIVEL, lo mantuvo señalado y luego lo limpió",
        format!(
            "{} paquetes seguidos con la señal activa y {} que ya estaban encolados; ninguno con la señal limpia",
            recibidos,
            restos.len()
        ),
    ))
}

fn modo_borde() -> R {
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let evento = Evento::crear().en("EventoCrear")?;
    puerto
        .observar(&evento, 0x33, senales::SENALADO, modo_espera::BORDE)
        .en("ObjetoEsperarAsincrono")?;
    evento.activar().en("ObjetoSenalar")?;
    evento.activar().en("ObjetoSenalar")?;
    let primero = vaciar(&puerto, 40)?;
    exigir(primero.len() == 1, || {
        format!("una sola transición produjo {} paquetes", primero.len())
    })?;
    evento.desactivar().en("ObjetoSenalar")?;
    evento.activar().en("ObjetoSenalar")?;
    let segundo = vaciar(&puerto, 40)?;
    exigir(segundo.len() == 1, || {
        format!("la segunda transición produjo {} paquetes", segundo.len())
    })?;
    Ok(dice(
        "observó un evento en modo BORDE: activar dos veces seguidas, limpiar y activar otra vez",
        "1 paquete por transición (2 en total), nada por la activación repetida",
    ))
}

fn modo_actividad() -> R {
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let (a, b) = Canal::crear().en("CanalCrear")?;
    puerto
        .observar(&b, 0x44, senales::LEGIBLE, modo_espera::ACTIVIDAD)
        .en("ObjetoEsperarAsincrono")?;
    for i in 0..3u8 {
        a.escribir(&[i]).en("CanalEscribir")?;
    }
    let paquetes = vaciar(&puerto, 50)?;
    let cuenta: u64 = paquetes.iter().map(|p| p.datos[1].max(1)).sum();
    exigir(cuenta == 3, || {
        format!("3 mensajes nuevos produjeron {} paquetes con cuenta total {}", paquetes.len(), cuenta)
    })?;
    Ok(dice(
        "observó un canal en modo ACTIVIDAD y le escribió 3 mensajes",
        format!("{} paquete(s) que suman 3 activaciones", paquetes.len()),
    ))
}

fn cancelar_espera() -> R {
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let evento = Evento::crear().en("EventoCrear")?;
    puerto
        .observar(&evento, 0x55, senales::SENALADO, modo_espera::NIVEL)
        .en("ObjetoEsperarAsincrono")?;
    puerto.cancelar_espera(0x55).en("PuertoCancelarEspera")?;
    evento.activar().en("ObjetoSenalar")?;
    let llegados = vaciar(&puerto, 30)?;
    exigir(llegados.is_empty(), || {
        format!("tras cancelar la espera llegaron {} paquetes", llegados.len())
    })?;
    Ok(dice(
        "observó un evento, canceló la espera por su clave y lo señaló",
        "no llegó ningún paquete",
    ))
}

fn eventos() -> R {
    let evento = Evento::crear().en("EventoCrear")?;
    exigir(
        evento.esperar(senales::SENALADO, plazo_ms(5)) == Err(Error::PlazoVencido),
        || "un evento recién creado ya estaba señalado".into(),
    )?;
    evento.activar().en("ObjetoSenalar")?;
    evento.esperar(senales::SENALADO, plazo_ms(5)).en("ObjetoEsperar")?;
    evento.desactivar().en("ObjetoSenalar")?;
    exigir(
        evento.esperar(senales::SENALADO, plazo_ms(5)) == Err(Error::PlazoVencido),
        || "limpiar el evento no apagó SENALADO".into(),
    )?;
    evento.senalar(0, senales::USUARIO_3).en("ObjetoSenalar(USUARIO_3)")?;
    let visto = evento.esperar(senales::USUARIO_3, plazo_ms(5)).en("ObjetoEsperar")?;
    exigir(visto & senales::USUARIO_3 != 0, || "no vio la señal de usuario".into())?;
    let observador = evento.duplicar_igual().en("ManijaDuplicar")?;
    let inicio = Instante::ahora();
    let despertador = hilo::lanzar("despertador", move || {
        hilo::dormir(Duracion::desde_ms(10));
        match evento.activar() {
            Ok(()) => 0,
            Err(_) => -1,
        }
    })
    .en("HiloCrear")?;
    observador.esperar(senales::SENALADO, plazo_ms(1000)).en("ObjetoEsperar(otro hilo)")?;
    let tardo = inicio.transcurrido();
    unir(despertador, 1000)?;
    Ok(dice(
        "señales SENALADO y de usuario, y una espera que otro hilo despierta a los 10 ms",
        format!("la espera terminó a los {}", tardo),
    ))
}

fn par_de_eventos() -> R {
    let (a, b) = ParEventos::crear().en("ParEventosCrear")?;
    a.senalar_par(0, senales::USUARIO_0).en("ObjetoSenalarPar")?;
    let visto = b.esperar(senales::USUARIO_0, plazo_ms(50)).en("ObjetoEsperar")?;
    exigir(visto & senales::USUARIO_0 != 0, || "el otro extremo no vio la señal".into())?;
    exigir(
        a.esperar(senales::USUARIO_0, plazo_ms(5)) == Err(Error::PlazoVencido),
        || "el extremo que señaló también la ve en sí mismo".into(),
    )?;
    b.senalar_par(senales::USUARIO_0, 0).ok();
    drop(b);
    let cerrado = a.esperar(senales::PAR_CERRADO, plazo_ms(100)).en("ObjetoEsperar(PAR_CERRADO)")?;
    exigir(cerrado & senales::PAR_CERRADO != 0, || "cerrar un extremo no marcó PAR_CERRADO".into())?;
    Ok(dice(
        "señaló USUARIO_0 al otro extremo de un par y cerró un extremo",
        "el otro extremo la vio, el propio no, y cerrar dejó PAR_CERRADO",
    ))
}

fn esperar_varios() -> R {
    let a = Evento::crear().en("EventoCrear")?;
    let b = Evento::crear().en("EventoCrear")?;
    let (canal, otro) = Canal::crear().en("CanalCrear")?;
    let mut elementos = [
        ElementoEspera { manija: a.en_bruto(), senales: senales::SENALADO, observadas: 0, _relleno: 0 },
        ElementoEspera { manija: b.en_bruto(), senales: senales::SENALADO, observadas: 0, _relleno: 0 },
        ElementoEspera { manija: canal.en_bruto(), senales: senales::LEGIBLE, observadas: 0, _relleno: 0 },
    ];
    let vacio = llamada::objeto_esperar_varios(&mut elementos, plazo_ms(10));
    exigir(vacio == Err(Error::PlazoVencido), || {
        format!("esperar sin nada señalado devolvió {:?}", vacio)
    })?;
    b.activar().en("ObjetoSenalar")?;
    let indice = llamada::objeto_esperar_varios(&mut elementos, plazo_ms(100)).en("ObjetoEsperarVarios")?;
    exigir(indice == 1, || format!("devolvió el índice {} y debía ser 1", indice))?;
    exigir(elementos[1].observadas & senales::SENALADO != 0, || {
        "el elemento 1 no trae sus señales observadas".into()
    })?;
    b.desactivar().en("ObjetoSenalar")?;
    let inicio = Instante::ahora();
    let escritor = hilo::lanzar("escribe-tarde", move || {
        hilo::dormir(Duracion::desde_ms(8));
        match otro.escribir(b"hola") {
            Ok(()) => 0,
            Err(_) => -1,
        }
    })
    .en("HiloCrear")?;
    let indice = llamada::objeto_esperar_varios(&mut elementos, plazo_ms(1000)).en("ObjetoEsperarVarios")?;
    let tardo = inicio.transcurrido();
    unir(escritor, 1000)?;
    exigir(indice == 2, || format!("devolvió el índice {} y debía ser 2 (el canal)", indice))?;
    Ok(dice(
        "esperó a la vez a dos eventos y un canal",
        format!("vence si nadie señala; devolvió el índice 1 y luego el 2 (canal) a los {}", tardo),
    ))
}
