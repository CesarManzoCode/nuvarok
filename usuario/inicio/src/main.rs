//! Primer programa de usuario de Nuvarok: enciende los servicios (`encender`)
//! y entra a Nuvarok (`entrar`). Si `sistema` no se sostiene, se queda
//! reescribiendo cada segundo un renglón con el tiempo encendido y la memoria
//! libre.
//!
//! Con la opción de arranque `pruebas` (D-038), antes de entrar ejercita en la
//! máquina real cada mecanismo del núcleo y cada pieza, y escribe en pantalla
//! una línea por prueba (qué mecanismo, qué hizo, lo medido y «bien» o el error
//! exacto). Ninguna falla detiene las pruebas. Al final muestra el resumen con
//! cada falla y guarda el informe en la USB.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use nv::consola::color;
use nv::tiempo::{Duracion, Instante};
use alloc::boxed::Box;
use alloc::format;
use nv::{Inicio, print, println};

mod apoyo;
mod ctx;
mod en_caliente;
mod encender;
mod ensamblador;
mod entrar;
mod guardar;
mod hijos;
mod informe;
mod medir;
mod programas;
mod pruebas;
mod zona_usb;

use ctx::Ctx;
use informe::Informe;

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    // Lanzado por la prueba de huésped, este mismo programa es lo que se prueba.
    if let Some((canal, cpus)) = pruebas::huesped::canal_de_adentro(&mut inicio) {
        return pruebas::huesped::adentro::correr(canal, cpus, inicio);
    }
    // Las pruebas de `terminal` usan las distribuciones de los datos.
    if inicio.con_pruebas()
        && let Err(t) = teclado::cargar(inicio.programas_con_indice())
    {
        nv::eprintln!("inicio: {}", t);
    }
    if inicio.con_pruebas() {
        probar_y_entrar(inicio)
    }
    let ctx = Ctx::nuevo(inicio.tomar_grupo_raiz(), inicio.tomar_recurso_raiz());
    // De aquí no se vuelve: vive lo que el programa, y lo usan otros hilos.
    let inicio: &'static Inicio = Box::leak(Box::new(inicio));
    let grabador = medir::empezar(&ctx, inicio);
    let encendidos = encender::encender(&ctx, inicio);
    entrar::entrar(&ctx, inicio, &encendidos.vivos(), grabador.as_ref());
    vigilar(&ctx)
}

/// Corre todas las pruebas, guarda el informe y entra a Nuvarok con los
/// servicios que quedaron corriendo.
fn probar_y_entrar(mut inicio: Inicio) -> ! {
    println!(
        "{}Nuvarok · inicio · prueba de todos los mecanismos del núcleo{}",
        color::CIAN_VIVO,
        color::REINICIAR
    );
    let mut informe = Informe::nuevo();
    // Lo que dice el mensaje inicial se comprueba antes de tomar las manijas.
    pruebas::arranque::ejecutar(&mut informe, &inicio);
    let ctx = Ctx::nuevo(inicio.tomar_grupo_raiz(), inicio.tomar_recurso_raiz());
    let inicio: &'static Inicio = Box::leak(Box::new(inicio));

    pruebas::manijas::ejecutar(&mut informe);
    pruebas::tiempo::ejecutar(&mut informe);
    pruebas::memoria::ejecutar(&mut informe, &ctx);
    pruebas::tareas::ejecutar(&mut informe, &ctx);
    pruebas::sincronizacion::ejecutar(&mut informe, &ctx);
    pruebas::comunicacion::ejecutar(&mut informe);
    pruebas::dinamico::ejecutar(&mut informe, &ctx, &inicio);
    pruebas::avisos::ejecutar(&mut informe);
    pruebas::excepciones::ejecutar(&mut informe, &ctx);
    pruebas::huesped::ejecutar(&mut informe, &ctx, &inicio);
    pruebas::plataforma::ejecutar(&mut informe, &ctx);
    pruebas::efi::ejecutar(&mut informe, &ctx);
    // El servicio queda corriendo; su conexión de control se guarda para darle
    // después la conexión con el servicio `hibernar`.
    let politica = pruebas::politica_energia::ejecutar(&mut informe, &ctx, inicio.programas_con_indice());
    pruebas::hibernacion::ejecutar(&mut informe, &ctx);
    pruebas::mediciones::ejecutar(&mut informe, &ctx);
    pruebas::estadisticas::ejecutar(&mut informe, &ctx);
    pruebas::errores::ejecutar(&mut informe, &ctx);
    pruebas::virtualizacion::ejecutar(&mut informe, &ctx);
    pruebas::fat::ejecutar(&mut informe, &inicio);
    pruebas::ext4::ejecutar(&mut informe, &inicio);
    pruebas::btrfs::ejecutar(&mut informe, &inicio);
    pruebas::archivos::ejecutar(&mut informe);
    pruebas::servicio_archivos::ejecutar(&mut informe, &ctx, &inicio);
    pruebas::ntfs::ejecutar(&mut informe, &inicio);
    pruebas::almacen::ejecutar(&mut informe);
    // El servicio de usuarios corre sobre su propio servicio de archivos (en memoria) y termina al acabar su sección.
    pruebas::servicio_usuarios::ejecutar(&mut informe, &ctx, &inicio);
    // El escritorio se prueba en memoria: no toma la pantalla.
    pruebas::escritorio::ejecutar(&mut informe);
    // La configuración corre sobre sus propios archivos y usuarios, en memoria.
    pruebas::configuracion::ejecutar(&mut informe, &ctx, &inicio);
    pruebas::aplicaciones::ejecutar(&mut informe);
    pruebas::terminal::ejecutar(&mut informe);
    pruebas::firmas::ejecutar(&mut informe);
    // La personalidad de Linux corre sobre sus propios archivos y usuarios, en memoria.
    pruebas::linux::ejecutar(&mut informe, &ctx, &inicio);
    pruebas::seguridad::ejecutar(&mut informe, &ctx, &inicio);
    pruebas::ancla_base::ejecutar(&mut informe, &ctx);
    pruebas::ancla::ejecutar(&mut informe, &ctx, &inicio);
    // El administrador de aparatos queda corriendo; la prueba de aparatos le
    // pide a él el aparato que toma y después se comprueban sus avisos.
    let mut administrador = pruebas::administrador::ejecutar(&mut informe, &ctx, inicio.programas_con_indice());
    // Los manejadores cuyos aparatos comparten grupo de aislamiento de la IOMMU
    // corren juntos en un `anfitrión`; los demás, como programa propio. Cada
    // sección de un manejador le pide su canal de servicio a este reparto, que
    // lanza lo que haga falta en el lugar de esa sección.
    // Qué aparatos son de quién lo completa el catálogo de controladores.
    let catalogo = pruebas::catalogo::ejecutar(&mut informe, &ctx, &inicio, administrador.as_ref());
    let mut manejadores =
        pruebas::manejadores::Manejadores::planificar(&mut informe, administrador.as_ref(), catalogo.as_ref().map(|c| c.cliente()));
    // El servicio de disco toma los controladores SATA por el administrador y
    // en esta sección solo lee.
    let disco = pruebas::disco::ejecutar(&mut informe, &ctx, inicio.programas_con_indice(), administrador.as_ref(), &mut manejadores);
    if let Some(c) = &catalogo {
        informe.probar("Los discos para el catálogo de controladores (ABRIR)", || {
            c.con_disco(disco.as_ref()).map(|()| informe::dice("le dio al catálogo una conexión de solo lectura con los discos", "aceptada"))
        });
    }
    // El servicio de hibernación escribe por el de disco: va después de él y
    // queda corriendo. Su sección no hiberna ni escribe en ningún disco. Deja
    // sin congelar el proceso que de verdad corre el servicio de disco (el
    // `anfitrion` si el disco comparte grupo de aislamiento con otros).
    let _hibernar = pruebas::hibernar::ejecutar(
        &mut informe,
        &ctx,
        inicio.programas_con_indice(),
        disco.as_ref(),
        &manejadores,
        politica.as_ref(),
    );
    // El servicio de red pide su Ethernet al administrador (por eso va después
    // de él y antes de la prueba de aparatos, que salta los ya entregados).
    let red = pruebas::red::ejecutar(&mut informe, &ctx, inicio.programas_con_indice(), administrador.as_ref(), &mut manejadores);
    if let Err(f) = pruebas::red::para_los_demas(red.as_ref(), &mut manejadores) {
        println!("{}la red para los demás manejadores: {}{}", color::ROJO_VIVO, f, color::REINICIAR);
    }
    // La depuración por red toma el transporte del depurador del núcleo y
    // abre su socket UDP en el servicio de red; queda corriendo hasta el final.
    let _depuracion_red =
        pruebas::depuracion_red::ejecutar(&mut informe, &ctx, inicio.programas_con_indice(), red.as_ref());
    // Los aparatos van al final: un acceso a puertos mal permitido mata el proceso.
    pruebas::aparatos::ejecutar(&mut informe, &ctx, administrador.as_mut());
    // El servicio USB toma los controladores xHCI por el administrador; va
    // después de la prueba de avisos, que cuenta las entregas del núcleo. Queda
    // corriendo hasta el final.
    // Recibe del servicio `red` (que ya corre) una conexión para registrar ahí
    // las interfaces RNDIS del celular: la entrega el anfitrión si `usb` y `red`
    // corren en el mismo proceso, o `inicio` si `usb` corre como programa propio.
    let usb = pruebas::usb::ejecutar(&mut informe, &ctx, inicio.programas_con_indice(), administrador.as_ref(), red.as_ref(), &mut manejadores);
    let entrada = pruebas::entrada::ejecutar(&mut informe, &ctx, inicio.programas_con_indice(), administrador.as_ref(), usb.as_ref(), &mut manejadores);
    // Con el USB ya están todos los sitios donde puede estar CONTROLADORES.PAQ:
    // el controlador de la Ethernet puede haber esperado hasta aquí.
    if let Some(c) = &catalogo {
        informe.probar("El USB para el catálogo de controladores (ABRIR, FIN)", || {
            c.con_usb(usb.as_ref()).map(|()| informe::dice("le dio al catálogo una conexión con el USB y le dijo que no hay más", "aceptada"))
        });
        pruebas::catalogo::con_los_discos(&mut informe, c, administrador.as_ref());
    }
    if let Some(r) = &red {
        pruebas::red::con_la_ethernet(&mut informe, r);
    }
    let wifi = pruebas::wifi::ejecutar(&mut informe, &ctx, inicio.programas_con_indice(), administrador.as_ref(), red.as_ref(), &mut manejadores);
    // La red por el celular: la interfaz RNDIS que el servicio `usb` registró en `red`.
    pruebas::rndis::ejecutar(&mut informe, usb.as_ref(), red.as_ref());

    guardar_parcial(&informe, &inicio, usb.as_ref(), "los discos de prueba");
    // Las piezas que se prueban en un disco de verdad usan la partición
    // NUVAROK-PRUEBAS de la USB de arranque, cada una en su zona.
    let zona = zona_usb::buscar(&mut informe, usb.as_ref(), &inicio);
    pruebas::cifrado::ejecutar(&mut informe, usb.as_ref(), zona.as_ref());
    pruebas::raid::ejecutar(&mut informe, usb.as_ref(), zona.as_ref());
    pruebas::volumenes::ejecutar(&mut informe, usb.as_ref(), zona.as_ref());
    pruebas::capas::ejecutar(&mut informe, &ctx, &inicio, usb.as_ref(), zona.as_ref());
    pruebas::almacen::montaje_usb(&mut informe, &ctx, &inicio, usb.as_ref(), zona.as_ref());
    pruebas::hora::ejecutar(&mut informe, &ctx, &inicio, red.as_ref());
    guardar_parcial(&informe, &inicio, usb.as_ref(), "las máquinas virtuales");
    pruebas::maquinas::ejecutar(&mut informe, &ctx);
    guardar_parcial(&informe, &inicio, usb.as_ref(), "la memoria de respaldo");
    pruebas::respaldo::ejecutar(&mut informe, &ctx, &inicio, administrador.as_ref(), &manejadores, usb.as_ref(), zona.as_ref());

    // El video cambia lo que se ve: si la pantalla o la máquina se detienen,
    // queda guardado lo probado hasta aquí.
    guardar_parcial(&informe, &inicio, usb.as_ref(), "el video");
    // Y desde aquí cada prueba deja dicho en la USB que empieza.
    match guardar::Avance::nuevo(&inicio, usb.as_ref()) {
        Ok(avance) => informe.seguir_avance(avance),
        Err(texto) => println!("{}el avance no se guardará en la USB: {}{}", color::ROJO_VIVO, texto, color::REINICIAR),
    }
    let video = pruebas::video::ejecutar(&mut informe, &ctx, &inicio, administrador.as_ref(), &mut manejadores);
    // El sonido va después del video y con su señal HDMI puesta (la que deja el
    // firmware es DVI, que no lleva sonido), y después de la prueba de aparatos
    // (que entrega y devuelve su controlador). Al terminar vuelve la consola.
    let con_sonido = video.as_ref().and_then(|v| v.poner_con_sonido(&mut informe));
    let sonido = pruebas::sonido::ejecutar(&mut informe, &ctx, inicio.programas_con_indice(), administrador.as_ref(), &mut manejadores);
    if let (Some(v), Some(superficie)) = (&video, con_sonido) {
        v.soltar(&mut informe, &ctx);
        drop(superficie);
    }
    informe.terminar_avance();
    let _manejadores = administrador.as_ref().map(|a| en_caliente::empezar(&ctx, inicio.programas_con_indice(), a, manejadores));

    let bluetooth = administrador.as_ref().and_then(|a| {
        pruebas::bluetooth::encender(&ctx, inicio.programas_con_indice(), a, catalogo.as_ref())
            .map_err(|f| println!("{}bluetooth: {}{}", color::ROJO_VIVO, f, color::REINICIAR))
            .ok()
    });

    // `impresion` no se prueba: queda lista para lanzarse cuando haga falta.
    let impresion = administrador.as_ref().zip(_manejadores.as_ref()).and_then(|(a, m)| {
        en_caliente::a_pedido(&ctx, inicio.programas_con_indice(), a, m, entorno::sistema::recibe::IMPRESION)
            .map_err(|f| println!("{}impresión: {}{}", color::ROJO_VIVO, f, color::REINICIAR))
            .ok()
    });

    // Para los módems: `buses` corre si hay aparatos, o cuando le hablen.
    let buses = administrador.as_ref().zip(_manejadores.as_ref()).and_then(|(a, m)| {
        en_caliente::a_pedido(&ctx, inicio.programas_con_indice(), a, m, entorno::sistema::recibe::BUSES)
            .map_err(|f| println!("{}buses: {}{}", color::ROJO_VIVO, f, color::REINICIAR))
            .ok()
    });

    let camara = administrador.as_ref().zip(_manejadores.as_ref()).and_then(|(a, m)| {
        en_caliente::a_pedido(&ctx, inicio.programas_con_indice(), a, m, entorno::sistema::recibe::CAMARA)
            .map_err(|f| println!("{}cámaras: {}{}", color::ROJO_VIVO, f, color::REINICIAR))
            .ok()
    });

    // `integracion` solo tiene con quién hablar dentro de una máquina virtual.
    let integracion = administrador.as_ref().zip(_manejadores.as_ref()).filter(|_| entorno::integracion::hay_anfitrion());
    let integracion = integracion.and_then(|(a, m)| {
        en_caliente::a_pedido(&ctx, inicio.programas_con_indice(), a, m, entorno::sistema::recibe::INTEGRACION)
            .map_err(|f| println!("{}integración: {}{}", color::ROJO_VIVO, f, color::REINICIAR))
            .ok()
    });

    // Lo que quedó corriendo es lo que recibirá `sistema`.
    let vivos = entrar::Vivos {
        usb: usb.as_ref(),
        wifi: wifi.as_ref(),
        video: video.as_ref(),
        red: red.as_ref(),
        energia: politica.as_ref(),
        disco: disco.as_ref(),
        sonido: sonido.as_ref(),
        bluetooth: bluetooth.as_ref(),
        entrada: entrada.as_ref(),
        impresion: impresion.as_ref(),
        buses: buses.as_ref(),
        camara: camara.as_ref(),
        integracion: integracion.as_ref(),
    };
    pruebas::sistema::ejecutar(&mut informe, &ctx, &inicio, &vivos);

    // La pantalla de fallo de un programa ocupa muchas líneas: va antes del
    // resumen para que el resumen quede a la vista al final.
    informe.seccion("fallo no atendido");
    println!(
        "un hijo lee la dirección 0 sin que nadie atienda su excepción: el núcleo debe mostrar su pantalla de fallo"
    );
    informe.probar("Fallo de programa sin quien lo atienda", || {
        pruebas::excepciones::fallo_no_atendido(&ctx)
    });

    // El informe completo se guarda en la USB de arranque antes del resumen,
    // para que el resumen diga si se pudo y termine con la cuenta total.
    let guardado = guardar::guardar(&informe, &inicio, usb.as_ref());
    informe.resumen(&guardado);
    // Solo con la opción de arranque `probar_fallo`: el núcleo se detiene a
    // propósito y el arranque siguiente muestra su volcado.
    pruebas::seguridad::fallo_a_proposito(&ctx);
    println!("\nEn {} segundos se entra a Nuvarok.", entrar::ESPERA_SEGUNDOS);
    entrar::esperar();
    entrar::entrar(&ctx, &inicio, &vivos, medir::empezar(&ctx, inicio).as_ref());
    vigilar(&ctx)
}

/// Guarda en la USB de arranque lo que lleva el informe, antes de una sección
/// que podría detener la máquina: así lo ya probado no se pierde (D-035).
fn guardar_parcial(informe: &Informe, inicio: &Inicio, usb: Option<&pruebas::usb::Prueba>, antes_de: &str) {
    match guardar::guardar(informe, inicio, usb) {
        Ok(texto) => println!("informe guardado antes de {}: {}", antes_de, texto),
        Err(texto) => println!("{}el informe no se pudo guardar antes de {}: {}{}", color::ROJO_VIVO, antes_de, texto, color::REINICIAR),
    }
}

/// Reescribe cada segundo, en un mismo renglón, el tiempo encendido y la
/// memoria libre, para que el resumen de arriba no se desplace. No vuelve.
fn vigilar(ctx: &Ctx) -> ! {
    println!();
    let mut proximo = Instante::ahora();
    loop {
        proximo = proximo.mas(Duracion::desde_s(1));
        let medicion = match ctx.raiz() {
            Ok(raiz) => raiz
                .mediciones_sistema()
                .map_err(|e| informe::Falla::con_error("MedicionesSistema", e)),
            Err(falla) => Err(falla),
        };
        let texto = match medicion {
            Ok(m) => format!(
                "encendido {} · memoria libre {} de {} · {} procesos · {} hilos",
                Duracion::desde_ns(m.tiempo_encendido_ns),
                apoyo::mib(m.memoria_libre),
                apoyo::mib(m.memoria_total),
                m.procesos,
                m.hilos
            ),
            Err(falla) => format!("{}vigilante: {}{}", color::ROJO_VIVO, falla, color::REINICIAR),
        };
        // Retorno de carro y espacios al final: tapa lo que quedara del renglón anterior.
        print!("\r{}{:16}", texto, "");
        // Un aviso o un error al dormir solo adelantan la siguiente línea.
        let _ = nv::llamada::dormir(proximo.plazo());
    }
}
