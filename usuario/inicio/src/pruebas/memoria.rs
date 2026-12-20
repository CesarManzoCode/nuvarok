//! Memoria: objetos, mapeos, permisos, W^X, demanda, operaciones, copia al
//! escribir, paginador de usuario, memoria entre procesos y presión.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::mem::offset_of;
use core::sync::atomic::Ordering;

use biblioteca as nv;
use nv::hilo;
use nv::interfaz::{
    CLON_COPIA_AL_ESCRIBIR, CLON_REBANADA, Cache, OperacionMemoria, OperacionPaginador, limite,
    mapeo, paquete, senales,
};
use nv::llamada;
use nv::tiempo::{self, Duracion, Instante};
use nv::{Error, Memoria, Paginador, Puerto};

use crate::apoyo::{Mapeo, esperar_senal, paginas, unir};
use crate::ctx::Ctx;
use crate::hijos::{BASE_COMPARTIDA, BASE_COW, Compartida, Hijo};
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::programas;

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("memoria");
    informe.probar("MemoriaCrear/Leer/Escribir/Tamano", crear_leer_escribir);
    informe.probar("MemoriaRedimensionar", redimensionar);
    informe.probar("EspacioMapear/Proteger (permisos y ejecución)", permisos);
    informe.probar("W^X rechazado", wx);
    informe.probar("Fallo de página por demanda", demanda);
    informe.probar("MemoriaOperar y EspacioOperar", operaciones);
    informe.probar("EspacioConsultar", consultas);
    informe.probar("MemoriaClonar (copia al escribir)", copia_al_escribir);
    informe.probar("MemoriaClonar (rebanada)", rebanada);
    informe.probar("MemoriaCache", cache);
    informe.probar("Paginador de usuario (PAGINADOR_LEER)", paginador_lectura);
    informe.probar(
        "Paginador de usuario (escribir, sucias, invalidar)",
        paginador_operaciones,
    );
    informe.probar("Memoria compartida y copia al escribir entre procesos", || {
        entre_procesos(ctx)
    });
    informe.probar("ProcesoLeerMemoria/EscribirMemoria", || memoria_ajena(ctx));
    informe.probar("Presión de memoria del grupo (límite blando)", || {
        presion_blanda(ctx)
    });
    informe.probar("Límite duro de memoria del grupo", || limite_duro(ctx));
}

fn crear_leer_escribir() -> R {
    let memoria = Memoria::crear(64 * 1024).en("MemoriaCrear")?;
    let tamano = memoria.tamano().en("MemoriaTamano")?;
    exigir(tamano == 65536, || format!("el tamaño es {} y debía ser 65536", tamano))?;
    let escrito: Vec<u8> = (0..5000u32).map(|i| (i.wrapping_mul(7) & 0xff) as u8).collect();
    let inicio = Instante::ahora();
    memoria.escribir(100, &escrito).en("MemoriaEscribir")?;
    let escritura = inicio.transcurrido();
    let mut leido = vec![0u8; escrito.len()];
    memoria.leer(100, &mut leido).en("MemoriaLeer")?;
    exigir(leido == escrito, || "lo leído no es lo escrito".into())?;
    let mut fuera = [0u8; 20];
    exigir(memoria.leer(65536 - 10, &mut fuera).is_err(), || {
        "leer más allá del final no dio error".into()
    })?;
    Ok(dice(
        "objeto de 64 KiB: escribió 5000 bytes cruzando páginas, los leyó y probó el límite",
        format!("tamaño {} bytes, escritura de 5000 bytes en {}", tamano, escritura),
    ))
}

fn redimensionar() -> R {
    let memoria = Memoria::crear_redimensionable(4096).en("MemoriaCrear(REDIMENSIONABLE)")?;
    memoria.escribir(0, &[7u8; 64]).en("MemoriaEscribir")?;
    memoria.redimensionar(16384).en("MemoriaRedimensionar(crecer)")?;
    let crecido = memoria.tamano().en("MemoriaTamano")?;
    exigir(crecido == 16384, || format!("tras crecer mide {}", crecido))?;
    let mut inicio = [0u8; 64];
    memoria.leer(0, &mut inicio).en("MemoriaLeer")?;
    exigir(inicio == [7u8; 64], || "crecer perdió el contenido".into())?;
    memoria.redimensionar(4096).en("MemoriaRedimensionar(achicar)")?;
    let achicado = memoria.tamano().en("MemoriaTamano")?;
    exigir(achicado == 4096, || format!("tras achicar mide {}", achicado))?;
    let fija = Memoria::crear(4096).en("MemoriaCrear")?;
    let rechazo = fija.redimensionar(8192);
    exigir(rechazo.is_err(), || {
        "un objeto no redimensionable aceptó cambiar de tamaño".into()
    })?;
    Ok(dice(
        "redimensionable 4 KiB → 16 KiB → 4 KiB con el contenido intacto",
        format!(
            "un objeto fijo rechaza cambiar de tamaño con {:?}",
            rechazo.err()
        ),
    ))
}

fn permisos() -> R {
    let espacio = nv::memoria::espacio_bruto();
    let memoria = Memoria::crear(8192).en("MemoriaCrear")?;
    let mapa = Mapeo::de(&memoria, 8192, mapeo::LEER | mapeo::ESCRIBIR)?;
    mapa.escribir_u8(0, 0x42)?;
    exigir(mapa.leer_u8(0)? == 0x42, || "lo escrito no se lee".into())?;
    let region = llamada::espacio_consultar(espacio, mapa.direccion() as u64)
        .en("EspacioConsultar")?;
    exigir(region.permisos & mapeo::PERMISOS == mapeo::LEER | mapeo::ESCRIBIR, || {
        format!("la región dice tener permisos {:#x}", region.permisos)
    })?;
    // SEGURIDAD: se cambian los permisos del mapeo propio de esta prueba; nada
    // más lo usa mientras tanto.
    unsafe { nv::memoria::proteger(mapa.direccion(), 8192, mapeo::LEER) }
        .en("EspacioProteger(solo lectura)")?;
    let solo_lectura = llamada::espacio_consultar(espacio, mapa.direccion() as u64)
        .en("EspacioConsultar")?;
    exigir(solo_lectura.permisos & mapeo::PERMISOS == mapeo::LEER, || {
        format!("tras proteger quedó con permisos {:#x}", solo_lectura.permisos)
    })?;
    exigir(mapa.leer_u8(0)? == 0x42, || "proteger perdió el contenido".into())?;
    // SEGURIDAD: se devuelve la escritura al mapeo propio.
    unsafe { nv::memoria::proteger(mapa.direccion(), 8192, mapeo::LEER | mapeo::ESCRIBIR) }
        .en("EspacioProteger(lectura y escritura)")?;
    mapa.escribir_u8(1, 9)?;
    // Código ejecutable: una página con `ret`.
    let codigo = Memoria::crear(4096).en("MemoriaCrear")?;
    codigo.escribir(0, &[0xC3]).en("MemoriaEscribir")?;
    let ejecutable = Mapeo::de(&codigo, 4096, mapeo::LEER | mapeo::EJECUTAR)?;
    // SEGURIDAD: la página contiene `ret`, que vuelve con la pila intacta y sin
    // tocar registros que la convención deba conservar.
    let funcion: extern "C" fn() =
        unsafe { core::mem::transmute::<usize, extern "C" fn()>(ejecutable.direccion()) };
    funcion();
    Ok(dice(
        "mapeó RW, comprobó la región, la pasó a solo lectura y de vuelta, y ejecutó una página RX",
        "permisos exactos en cada paso; la función `ret` volvió bien",
    ))
}

fn wx() -> R {
    let memoria = Memoria::crear(4096).en("MemoriaCrear")?;
    let todo = mapeo::LEER | mapeo::ESCRIBIR | mapeo::EJECUTAR;
    let rechazo_mapear = match nv::memoria::mapear(&memoria, 0, 4096, todo) {
        Ok(direccion) => {
            // SEGURIDAD: el mapeo es el recién hecho y nadie más lo usa.
            let _ = unsafe { nv::memoria::desmapear(direccion, 4096) };
            return Err(Falla::texto(
                "mapear RWX se aceptó: W^X no se aplica al mapear",
            ));
        }
        Err(e) => e,
    };
    let otra = Memoria::crear(4096).en("MemoriaCrear")?;
    let mapa = Mapeo::de(&otra, 4096, mapeo::LEER | mapeo::ESCRIBIR)?;
    // SEGURIDAD: si el núcleo la aceptara, la página seguiría siendo de datos
    // de esta prueba; no se ejecuta.
    let rechazo_proteger = match unsafe { nv::memoria::proteger(mapa.direccion(), 4096, todo) } {
        Ok(()) => {
            return Err(Falla::texto(
                "proteger a RWX se aceptó: W^X no se aplica al proteger",
            ));
        }
        Err(e) => e,
    };
    Ok(dice(
        "intentó mapear y proteger una página como lectura+escritura+ejecución",
        format!(
            "mapear: {:?} ({}); proteger: {:?} ({})",
            rechazo_mapear,
            rechazo_mapear.nombre(),
            rechazo_proteger,
            rechazo_proteger.nombre()
        ),
    ))
}

fn residente(direccion: usize) -> Result<u64, Falla> {
    llamada::espacio_consultar(nv::memoria::espacio_bruto(), direccion as u64)
        .map(|region| region.residente)
        .en("EspacioConsultar")
}

fn demanda() -> R {
    const PAGINAS: usize = 256;
    let largo = PAGINAS * 4096;
    let memoria = Memoria::crear(largo as u64).en("MemoriaCrear")?;
    let mapa = Mapeo::de(&memoria, largo, mapeo::LEER | mapeo::ESCRIBIR)?;
    let antes = residente(mapa.direccion())?;
    let inicio = tiempo::monotonico();
    for i in 0..PAGINAS {
        mapa.escribir_u8(i * 4096 + 17, (i & 0xff) as u8)?;
    }
    let fin = tiempo::monotonico();
    for i in 0..PAGINAS {
        let valor = mapa.leer_u8(i * 4096 + 17)?;
        exigir(valor == (i & 0xff) as u8, || {
            format!("la página {} leyó {} y se escribió {}", i, valor, i & 0xff)
        })?;
    }
    let despues = residente(mapa.direccion())?;
    exigir(despues > antes, || {
        format!("tocar {} páginas no aumentó lo residente ({} → {})", PAGINAS, antes, despues)
    })?;
    Ok(dice(
        format!("tocó {} páginas de un mapeo de 1 MiB sin confirmar", PAGINAS),
        format!(
            "{} ns por fallo de página; residente {} → {}",
            fin.saturating_sub(inicio) / PAGINAS as i64,
            antes,
            despues
        ),
    ))
}

fn operaciones() -> R {
    let largo = 16 * 4096usize;
    let memoria = Memoria::crear(largo as u64).en("MemoriaCrear")?;
    let mapa = Mapeo::de(&memoria, largo, mapeo::LEER | mapeo::ESCRIBIR)?;
    let espacio = nv::memoria::espacio_bruto();
    let mut problemas: Vec<String> = Vec::new();
    let mut correctas = 0u32;
    let operaciones = [
        (OperacionMemoria::Confirmar, "Confirmar"),
        (OperacionMemoria::Bloquear, "Bloquear"),
        (OperacionMemoria::Desbloquear, "Desbloquear"),
        (OperacionMemoria::Precargar, "Precargar"),
        (OperacionMemoria::NoNecesario, "NoNecesario"),
        (OperacionMemoria::VaciarCache, "VaciarCache"),
    ];
    for (operacion, nombre) in operaciones {
        match memoria.operar(operacion, 0, largo as u64) {
            Ok(()) => correctas += 1,
            Err(e) => problemas.push(format!("MemoriaOperar({}): {:?}", nombre, e)),
        }
        // SEGURIDAD: el rango es el mapeo propio de la prueba; ninguna de estas
        // operaciones invalida referencias que se usen después.
        let r = unsafe {
            llamada::espacio_operar(espacio, operacion, mapa.direccion() as u64, largo as u64)
        };
        match r {
            Ok(()) => correctas += 1,
            Err(e) => problemas.push(format!("EspacioOperar({}): {:?}", nombre, e)),
        }
    }
    mapa.llenar(0xAB);
    match memoria.operar(OperacionMemoria::Cero, 0, largo as u64) {
        Ok(()) if mapa.contar(0) == largo => correctas += 1,
        Ok(()) => problemas.push("Cero no puso todo en cero".into()),
        Err(e) => problemas.push(format!("MemoriaOperar(Cero): {:?}", e)),
    }
    mapa.llenar(0xCD);
    // SEGURIDAD: se descarta el mapeo propio de la prueba, que se vuelve a leer
    // después como ceros.
    match unsafe {
        llamada::espacio_operar(
            espacio,
            OperacionMemoria::Descartar,
            mapa.direccion() as u64,
            largo as u64,
        )
    } {
        Ok(()) if mapa.contar(0) == largo => correctas += 1,
        Ok(()) => problemas.push("Descartar no dejó las páginas en cero".into()),
        Err(e) => problemas.push(format!("EspacioOperar(Descartar): {:?}", e)),
    }
    exigir(problemas.is_empty(), || problemas.join("; "))?;
    Ok(dice(
        "Confirmar, Bloquear, Desbloquear, Precargar, NoNecesario, VaciarCache sobre el objeto y el espacio, más Cero y Descartar",
        format!("{} operaciones bien, el contenido vuelve a cero", correctas),
    ))
}

fn consultas() -> R {
    let espacio = nv::memoria::espacio_bruto();
    let local = 0u64;
    let en_monton = vec![1u8; 64];
    let funcion = consultas as *const () as usize;
    let pila = &local as *const u64 as usize;
    let monton = en_monton.as_ptr() as usize;
    let pagina = tiempo::pagina().map(|p| p as *const _ as usize);
    let mut texto = String::new();
    let casos = [
        ("código", funcion, mapeo::EJECUTAR, mapeo::ESCRIBIR),
        ("pila", pila, mapeo::ESCRIBIR, mapeo::EJECUTAR),
        ("montón", monton, mapeo::ESCRIBIR, mapeo::EJECUTAR),
    ];
    for (nombre, direccion, exige, prohibe) in casos {
        let region = llamada::espacio_consultar(espacio, direccion as u64)
            .en("EspacioConsultar")?;
        exigir(
            region.permisos & exige != 0 && region.permisos & prohibe == 0,
            || {
                format!(
                    "{}: permisos {:#x} en [{:#x}, +{:#x})",
                    nombre, region.permisos, region.inicio, region.largo
                )
            },
        )?;
        exigir(
            region.inicio <= direccion as u64
                && (direccion as u64) < region.inicio.saturating_add(region.largo),
            || format!("{}: la región no contiene la dirección", nombre),
        )?;
        texto.push_str(&format!(
            "{} {:#x}+{}K permisos {:#x}; ",
            nombre,
            region.inicio,
            region.largo / 1024,
            region.permisos
        ));
    }
    if let Some(direccion) = pagina {
        let region = llamada::espacio_consultar(espacio, direccion as u64)
            .en("EspacioConsultar(página de tiempo)")?;
        exigir(region.permisos & mapeo::ESCRIBIR == 0, || {
            "la página de tiempo es escribible".into()
        })?;
        texto.push_str(&format!("página de tiempo permisos {:#x}; ", region.permisos));
    }
    exigir(
        llamada::espacio_consultar(espacio, 0x1000).is_err(),
        || "una dirección sin mapear respondió con una región".into(),
    )?;
    Ok(dice(
        "consultó la región de una función, la pila, el montón y la página de tiempo",
        format!("{}la dirección 0x1000 no está mapeada", texto),
    ))
}

fn copia_al_escribir() -> R {
    let base = Memoria::crear(8192).en("MemoriaCrear")?;
    base.escribir(0, &[0xAAu8; 8192]).en("MemoriaEscribir")?;
    let clon = base
        .clonar(CLON_COPIA_AL_ESCRIBIR, 0, 8192)
        .en("MemoriaClonar")?;
    let a = Mapeo::de(&base, 8192, mapeo::LEER | mapeo::ESCRIBIR)?;
    let b = Mapeo::de(&clon, 8192, mapeo::LEER | mapeo::ESCRIBIR)?;
    exigir(b.leer_u8(0)? == 0xAA, || "el clon no empieza con el contenido del original".into())?;
    b.escribir_u8(0, 0x11)?;
    exigir(a.leer_u8(0)? == 0xAA, || "escribir en el clon cambió el original".into())?;
    exigir(b.leer_u8(0)? == 0x11, || "el clon no guardó su escritura".into())?;
    a.escribir_u8(4096, 0x22)?;
    exigir(b.leer_u8(4096)? == 0xAA, || {
        "escribir en el original cambió el clon".into()
    })?;
    let mut byte = [0u8; 1];
    clon.leer(0, &mut byte).en("MemoriaLeer(clon)")?;
    exigir(byte[0] == 0x11, || "MemoriaLeer del clon no ve su escritura".into())?;
    Ok(dice(
        "clonó con copia al escribir, escribió en cada lado y miró el otro",
        "los dos quedan aislados, con el contenido inicial compartido",
    ))
}

fn rebanada() -> R {
    let base = Memoria::crear(8192).en("MemoriaCrear")?;
    let parte = base.clonar(CLON_REBANADA, 4096, 4096).en("MemoriaClonar(rebanada)")?;
    exigir(
        parte.tamano().en("MemoriaTamano")? == 4096,
        || "la rebanada no mide una página".into(),
    )?;
    base.escribir(4096, &[0x5C]).en("MemoriaEscribir")?;
    let mut byte = [0u8; 1];
    parte.leer(0, &mut byte).en("MemoriaLeer(rebanada)")?;
    exigir(byte[0] == 0x5C, || "la rebanada no comparte las páginas".into())?;
    Ok(dice(
        "rebanada de la segunda página de un objeto",
        "comparte páginas: lo escrito en el original se ve en la rebanada",
    ))
}

/// La RAM solo admite caché normal, porque el mapa directo del núcleo la ve
/// así (declaración `memoria`, `fijar_cache`); las demás políticas son para
/// memoria física que no es RAM (registros de aparatos, framebuffer), y las
/// ejercitan las pruebas de aparatos y de pantalla.
fn cache() -> R {
    let memoria = Memoria::crear(16384).en("MemoriaCrear")?;
    memoria.cache(Cache::Normal).en("MemoriaCache(normal)")?;
    let mapa = Mapeo::de(&memoria, 16384, mapeo::LEER | mapeo::ESCRIBIR)?;
    let inicio = Instante::ahora();
    mapa.llenar(0x3C);
    let tardo = inicio.transcurrido();
    exigir(mapa.contar(0x3C) == 16384, || "con caché normal lo escrito no se lee".into())?;
    drop(mapa);
    let mut texto = format!("normal: aceptada, {} por 16 KiB", tardo);
    let rechazadas = [
        (Cache::SinCache, "sin caché"),
        (Cache::CombinarEscrituras, "combinar escrituras"),
        (Cache::EscrituraDirecta, "escritura directa"),
    ];
    for (politica, nombre) in rechazadas {
        let ram = Memoria::crear(16384).en("MemoriaCrear")?;
        let resultado = ram.cache(politica);
        exigir(resultado == Err(Error::ArgumentoInvalido), || {
            format!(
                "la política «{}» sobre RAM devolvió {:?} y debía rechazarse con ArgumentoInvalido",
                nombre, resultado
            )
        })?;
        texto.push_str(&format!("; {}: rechazada sobre RAM", nombre));
    }
    Ok(dice(
        "fijó la caché normal en RAM y llenó 16 KiB; pidió las otras tres políticas sobre RAM",
        texto,
    ))
}

// ---------------------------------------------------------------------------
// Paginador de usuario
// ---------------------------------------------------------------------------

/// Contenido que el paginador de prueba da a cada página.
fn patron(pagina: u64) -> u8 {
    pagina.wrapping_add(1).wrapping_mul(0x11) as u8
}

#[derive(Default)]
struct Servidor {
    lecturas: u32,
    escrituras: u32,
    sucias: u32,
    cerradas: u32,
    ultima_sucia: [u64; 4],
}

fn servir_lectura(
    paginador: &Paginador,
    memoria: &Memoria,
    desplazamiento: u64,
    largo: u64,
) -> Result<(), Falla> {
    let tamano = paginas(largo).max(4096);
    let fuente = Memoria::crear(tamano).en("MemoriaCrear(fuente)")?;
    let mut datos = vec![0u8; tamano as usize];
    for (i, trozo) in datos.chunks_mut(4096).enumerate() {
        trozo.fill(patron(desplazamiento / 4096 + i as u64));
    }
    fuente.escribir(0, &datos).en("MemoriaEscribir(fuente)")?;
    paginador
        .proveer(memoria, desplazamiento, tamano, &fuente, 0)
        .en("PaginadorProveer")
}

/// Atiende a lo más un paquete del puerto. Devuelve si había uno.
fn atender(
    paginador: &Paginador,
    memoria: &Memoria,
    puerto: &Puerto,
    servidor: &mut Servidor,
    espera_ms: u64,
) -> Result<bool, Falla> {
    match puerto.esperar_uno(crate::apoyo::plazo_ms(espera_ms)) {
        Ok(p) => {
            match p.tipo {
                paquete::PAGINADOR_LEER => {
                    servir_lectura(paginador, memoria, p.datos[1], p.datos[2])?;
                    servidor.lecturas += 1;
                }
                paquete::PAGINADOR_ESCRIBIR => servidor.escrituras += 1,
                paquete::PAGINADOR_SUCIAS => {
                    servidor.sucias += 1;
                    servidor.ultima_sucia = p.datos;
                }
                paquete::PAGINADOR_CERRADA => servidor.cerradas += 1,
                otro => {
                    return Err(Falla::texto(format!(
                        "llegó un paquete de tipo {} que el paginador no esperaba",
                        otro
                    )));
                }
            }
            Ok(true)
        }
        Err(Error::PlazoVencido) => Ok(false),
        Err(e) => Err(Falla::con_error("PuertoEsperar", e)),
    }
}

fn paginador_lectura() -> R {
    const CLAVE: u64 = 0xA11CE;
    let paginador = Paginador::crear(0).en("PaginadorCrear")?;
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let largo = 4 * 4096u64;
    let memoria = paginador
        .crear_memoria(&puerto, CLAVE, largo, 0)
        .en("PaginadorCrearMemoria")?;
    let mapa = Mapeo::de(&memoria, largo as usize, mapeo::LEER | mapeo::ESCRIBIR)?;
    let base = mapa.direccion();
    let lector = hilo::lanzar("paginador-lector", move || {
        // SEGURIDAD: lecturas dentro del mapeo paginado, que vive hasta que la
        // prueba termina de esperar a este hilo.
        let a = unsafe { core::ptr::read_volatile((base + 2 * 4096 + 7) as *const u8) };
        let b = unsafe { core::ptr::read_volatile((base + 100) as *const u8) };
        i64::from(a) | (i64::from(b) << 8)
    })
    .en("HiloCrear")?;
    let mut servidor = Servidor::default();
    let inicio = Instante::ahora();
    let limite = inicio.mas(Duracion::desde_s(3));
    while !lector.ha_terminado() {
        exigir(!limite.vencido(), || {
            "el hilo seguía bloqueado en el fallo de página a los 3 s".into()
        })?;
        atender(&paginador, &memoria, &puerto, &mut servidor, 50)?;
    }
    let tardo = inicio.transcurrido();
    let codigo = unir(lector, 1000)?;
    exigir(codigo == (0x33 | (0x11 << 8)), || {
        format!("el hilo leyó {:#x} y esperaba 0x1133", codigo)
    })?;
    exigir(servidor.lecturas >= 2, || {
        format!("solo hubo {} peticiones de lectura", servidor.lecturas)
    })?;
    Ok(dice(
        "un hilo toca dos páginas de memoria paginada y este atiende PAGINADOR_LEER",
        format!(
            "{} peticiones atendidas con PaginadorProveer, contenido correcto, {}",
            servidor.lecturas, tardo
        ),
    ))
}

fn paginador_operaciones() -> R {
    const CLAVE: u64 = 0xB0B;
    let paginador = Paginador::crear(0).en("PaginadorCrear")?;
    let puerto = Puerto::crear().en("PuertoCrear")?;
    let largo = 2 * 4096u64;
    let memoria = paginador
        .crear_memoria(&puerto, CLAVE, largo, 0)
        .en("PaginadorCrearMemoria")?;
    let mapa = Mapeo::de(&memoria, largo as usize, mapeo::LEER | mapeo::ESCRIBIR)?;
    let base = mapa.direccion();
    let mut servidor = Servidor::default();

    // 1. Un hilo lee y luego escribe la primera página.
    let escritor = hilo::lanzar("paginador-escritor", move || {
        // SEGURIDAD: acceso dentro del mapeo paginado de la prueba.
        let leido = unsafe { core::ptr::read_volatile((base + 5) as *const u8) };
        unsafe { core::ptr::write_volatile((base + 5) as *mut u8, leido ^ 0xFF) };
        i64::from(leido)
    })
    .en("HiloCrear")?;
    let limite = Instante::ahora().mas(Duracion::desde_s(3));
    while !escritor.ha_terminado() {
        exigir(!limite.vencido(), || {
            "el hilo escritor seguía bloqueado a los 3 s (¿PAGINADOR_ESCRIBIR espera respuesta?)".into()
        })?;
        atender(&paginador, &memoria, &puerto, &mut servidor, 50)?;
    }
    let leido = unir(escritor, 1000)?;
    exigir(leido == 0x11, || format!("leyó {:#x} y esperaba 0x11", leido))?;

    // 2. Se piden las páginas sucias.
    paginador
        .operar(&memoria, OperacionPaginador::ConsultarSucias, 0, largo, 0)
        .en("PaginadorOperar(ConsultarSucias)")?;
    let limite = Instante::ahora().mas(Duracion::desde_ms(1000));
    while servidor.sucias == 0 && !limite.vencido() {
        atender(&paginador, &memoria, &puerto, &mut servidor, 50)?;
    }
    exigir(servidor.sucias > 0, || {
        "ConsultarSucias no produjo ningún paquete PAGINADOR_SUCIAS".into()
    })?;

    // 3. Se marca escrita y se invalida; la siguiente lectura vuelve a pedirse.
    paginador
        .operar(&memoria, OperacionPaginador::Escrito, 0, largo, 0)
        .en("PaginadorOperar(Escrito)")?;
    paginador
        .operar(&memoria, OperacionPaginador::Invalidar, 0, largo, 0)
        .en("PaginadorOperar(Invalidar)")?;
    let antes = servidor.lecturas;
    let lector = hilo::lanzar("paginador-relector", move || {
        // SEGURIDAD: lectura dentro del mapeo paginado de la prueba.
        i64::from(unsafe { core::ptr::read_volatile((base + 5) as *const u8) })
    })
    .en("HiloCrear")?;
    let limite = Instante::ahora().mas(Duracion::desde_s(3));
    while !lector.ha_terminado() {
        exigir(!limite.vencido(), || {
            "tras Invalidar la relectura quedó bloqueada".into()
        })?;
        atender(&paginador, &memoria, &puerto, &mut servidor, 50)?;
    }
    let releido = unir(lector, 1000)?;
    exigir(servidor.lecturas > antes, || {
        "tras Invalidar no se volvió a pedir la página".into()
    })?;
    exigir(releido == 0x11, || {
        format!("la relectura dio {:#x} y esperaba 0x11 del paginador", releido)
    })?;
    Ok(dice(
        "escritura sobre página limpia, ConsultarSucias, Escrito e Invalidar",
        format!(
            "{} escrituras notificadas, {} paquetes de sucias {:?}, la relectura se pidió de nuevo ({} lecturas)",
            servidor.escrituras, servidor.sucias, servidor.ultima_sucia, servidor.lecturas
        ),
    ))
}

// ---------------------------------------------------------------------------
// Memoria entre procesos
// ---------------------------------------------------------------------------

fn entre_procesos(ctx: &Ctx) -> R {
    let compartida = Compartida::nueva()?;
    let pagina = compartida.pagina();
    pagina.dato[0].store(41, Ordering::Release);
    let base = Memoria::crear(4096).en("MemoriaCrear")?;
    base.escribir(0, &[0xAAu8; 4096]).en("MemoriaEscribir")?;
    let clon = base
        .clonar(CLON_COPIA_AL_ESCRIBIR, 0, 4096)
        .en("MemoriaClonar")?;
    let programa = programas::memoria_hijo(BASE_COMPARTIDA, BASE_COW);
    let hijo = Hijo::crear(ctx.grupo()?, "memoria", 0, &programa)?;
    hijo.mapear(
        compartida.memoria(),
        BASE_COMPARTIDA,
        4096,
        mapeo::LEER | mapeo::ESCRIBIR,
    )?;
    hijo.mapear(&clon, BASE_COW, 4096, mapeo::LEER | mapeo::ESCRIBIR)?;
    let inicio = Instante::ahora();
    hijo.iniciar()?;
    let codigo = hijo.esperar_fin(2000)?;
    let tardo = inicio.transcurrido();
    exigir(codigo == 0, || format!("el hijo salió con el código {}", codigo))?;
    let respuesta = pagina.dato[1].load(Ordering::Acquire);
    exigir(respuesta == 42, || {
        format!("el hijo dejó {} y debía dejar 42 (41 + 1)", respuesta)
    })?;
    let mut byte = [0u8; 1];
    base.leer(0, &mut byte).en("MemoriaLeer(original)")?;
    exigir(byte[0] == 0xAA, || "la escritura del hijo cambió el original".into())?;
    clon.leer(0, &mut byte).en("MemoriaLeer(clon)")?;
    exigir(byte[0] == 0x55, || "el clon no recibió la escritura del hijo".into())?;
    Ok(dice(
        "un hijo suma 1 en una página compartida y escribe en un clon con copia al escribir",
        format!(
            "compartida 41 → {}, original intacto (0xAA), clon con 0x55; todo en {}",
            respuesta, tardo
        ),
    ))
}

fn memoria_ajena(ctx: &Ctx) -> R {
    let compartida = Compartida::nueva()?;
    let hijo = Hijo::crear(ctx.grupo()?, "ajena", 0, &programas::bucle())?;
    hijo.mapear(
        compartida.memoria(),
        BASE_COMPARTIDA,
        4096,
        mapeo::LEER | mapeo::ESCRIBIR,
    )?;
    hijo.iniciar()?;
    let mut codigo = [0u8; 2];
    let leidos = hijo
        .proceso
        .leer_memoria(crate::hijos::BASE_CODIGO, &mut codigo)
        .en("ProcesoLeerMemoria")?;
    exigir(leidos == 2 && codigo == [0xEB, 0xFE], || {
        format!("leyó {} bytes del código del hijo: {:02x?}", leidos, codigo)
    })?;
    let texto = b"escrito desde el padre";
    let desplazamiento = offset_of!(crate::hijos::Pagina, texto);
    let escritos = hijo
        .proceso
        .escribir_memoria(BASE_COMPARTIDA + desplazamiento as u64, texto)
        .en("ProcesoEscribirMemoria")?;
    exigir(escritos == texto.len(), || format!("escribió {} bytes", escritos))?;
    let mut vuelto = vec![0u8; texto.len()];
    compartida
        .memoria()
        .leer(desplazamiento as u64, &mut vuelto)
        .en("MemoriaLeer")?;
    exigir(vuelto == texto, || {
        "lo escrito en el hijo no aparece en la memoria compartida".into()
    })?;
    let fuera = hijo.proceso.leer_memoria(0x1000, &mut codigo);
    exigir(fuera.is_err(), || {
        "leer una dirección sin mapear del hijo no dio error".into()
    })?;
    Ok(dice(
        "leyó el código de un hijo y escribió en su página compartida desde otro proceso",
        format!(
            "leyó EB FE, escribió {} bytes visibles en la memoria compartida; dirección sin mapear: {:?}",
            escritos,
            fuera.err()
        ),
    ))
}

// ---------------------------------------------------------------------------
// Presión y límites de memoria del grupo
// ---------------------------------------------------------------------------

fn presion_blanda(ctx: &Ctx) -> R {
    let grupo = ctx.grupo()?.crear_hijo(0).en("GrupoCrear")?;
    grupo
        .limite(limite::MEMORIA_BLANDO, 256 * 1024)
        .en("GrupoLimite(MEMORIA_BLANDO)")?;
    let programa = programas::confirmar_memoria(2 * 1024 * 1024);
    let hijo = Hijo::crear(&grupo, "presion", 0, &programa)?;
    let inicio = Instante::ahora();
    hijo.iniciar()?;
    let observadas = esperar_senal(&grupo, senales::PRESION_MEMORIA, 2000)
        .en("ObjetoEsperar(PRESION_MEMORIA)")?;
    let senal = inicio.transcurrido();
    exigir(observadas & senales::PRESION_MEMORIA != 0, || {
        format!("observó {:#x} y no PRESION_MEMORIA", observadas)
    })?;
    let codigo = hijo.esperar_fin(2000)?;
    exigir(codigo == 0, || {
        format!("con solo límite blando el hijo recibió el resultado {}", codigo)
    })?;
    let info = grupo.info_grupo().en("GrupoInfo")?;
    Ok(dice(
        "un hijo confirma 2 MiB en un grupo con límite blando de 256 KiB",
        format!(
            "PRESION_MEMORIA a los {}, el grupo usa {} KiB",
            senal,
            info.memoria / 1024
        ),
    ))
}

fn limite_duro(ctx: &Ctx) -> R {
    let grupo = ctx.grupo()?.crear_hijo(0).en("GrupoCrear")?;
    grupo
        .limite(limite::MEMORIA_DURO, 512 * 1024)
        .en("GrupoLimite(MEMORIA_DURO)")?;
    let programa = programas::confirmar_memoria(2 * 1024 * 1024);
    let hijo = Hijo::crear(&grupo, "duro", 0, &programa)?;
    hijo.iniciar()?;
    let codigo = hijo.esperar_fin(2000)?;
    let esperado = -(Error::SinMemoria as i64);
    exigir(codigo == esperado, || {
        format!(
            "el hijo confirmó 2 MiB con límite duro de 512 KiB y salió con {} (esperaba {} = SinMemoria)",
            codigo, esperado
        )
    })?;
    let info = grupo.info_grupo().en("GrupoInfo")?;
    exigir(info.memoria <= 512 * 1024 + 4096, || {
        format!("el grupo usa {} bytes sobre un límite de 512 KiB", info.memoria)
    })?;
    Ok(dice(
        "un hijo confirma 2 MiB en un grupo con límite duro de 512 KiB",
        format!("SinMemoria, el grupo se queda en {} KiB", info.memoria / 1024),
    ))
}
