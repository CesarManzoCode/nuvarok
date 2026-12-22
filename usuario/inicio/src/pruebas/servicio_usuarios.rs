//! El servicio `usuarios` (`usuario/usuarios`): base de usuarios y grupos,
//! contraseñas con derivación lenta, sesiones con su conexión con `archivos`
//! y derechos con nombre.
//!
//! Lanza `ARCHIVOS.ELF` y `USUARIOS.ELF` del paquete de arranque con
//! `biblioteca::lanzar` y los ejercita solo por sus canales. Todo lo que el
//! servicio guarda va por `archivos` a su **raíz en memoria**: nada toca el
//! servicio `disco` ni ningún aparato de almacenamiento.
//!
//! Orden: las primitivas (BLAKE2b y Argon2id contra los vectores de los RFC),
//! el arranque sin base, altas, entrada con contraseña correcta e incorrecta,
//! bloqueo con espera, cuenta bloqueada y vencimientos, cambio de contraseña,
//! archivos creados y accesos por permisos y por grupo, cambio de usuario,
//! derechos con nombre, testigos, salir, baja, lo guardado en la base y un
//! segundo arranque que la vuelve a cargar.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use archivos::Cliente as ClienteArchivos;
use biblioteca as nv;
use comun::archivos::{Cambios, Credencial, ErrorArchivos, Permisos};
use nv::hilo;
use nv::interfaz::{TipoRecurso, papel};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Inicio};
use usuarios::argon2::{self, Parametros, Traza};
use usuarios::blake2b;
use usuarios::cliente::{Cliente as ClienteUsuarios, Entrada};
use usuarios::contrasenas;
use usuarios::errores::ErrorUsuarios;
use usuarios::formato;
use usuarios::modelo::{CambiosUsuario, NuevoUsuario, Politica, Sujeto};
use usuarios::protocolo::{NOMBRE_ARCHIVOS, NOMBRE_CANAL, derechos as nombres_de_derechos};

use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

const PROGRAMA_ARCHIVOS: &str = "archivos.elf";
const PROGRAMA_USUARIOS: &str = "usuarios.elf";

type S<T> = Result<T, usuarios::ErrorServicio>;
type A<T> = Result<T, archivos::ErrorServicio>;

/// Pasa un error del servicio de usuarios a una falla de la prueba, con todo su texto.
fn ok<T>(r: S<T>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

/// Pasa un error de archivos a una falla de la prueba.
fn oka<T>(r: A<T>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

/// Exige que una operación falle con exactamente ese error del servicio.
fn niega<T>(r: S<T>, esperado: ErrorUsuarios, que: &str) -> Result<(), Falla> {
    match r {
        Err(e) if e.es(esperado) => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba «{}» y llegó «{}»", que, esperado, e))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba «{}» y salió bien", que, esperado))),
    }
}

/// Exige que una operación de archivos falle con exactamente ese error.
fn niega_a<T>(r: A<T>, esperado: ErrorArchivos, que: &str) -> Result<(), Falla> {
    match r {
        Err(e) if e.es(esperado) => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba «{}» y llegó «{}»", que, esperado, e))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba «{}» y salió bien", que, esperado))),
    }
}

/// Un usuario que entró: su conexión con `usuarios` y la de `archivos`.
struct Sesion {
    u: ClienteUsuarios,
    e: Entrada,
}

/// Lo que queda vivo durante la sección.
struct Mundo {
    archivos_lanzado: Lanzado,
    usuarios_lanzado: Lanzado,
    /// La conexión del dueño de la máquina con `archivos` (la de la prueba).
    arch: ClienteArchivos,
    /// Una conexión anónima con `usuarios`.
    anonima: ClienteUsuarios,
    dueno: Option<Sesion>,
    ana: Option<Sesion>,
    beto: Option<Sesion>,
    carla: Option<Sesion>,
}

const CLAVE_ANA: &[u8] = "contraseña de ana".as_bytes();
const CLAVE_BETO: &[u8] = b"beto-1234-xyz";
const CLAVE_CARLA: &[u8] = b"carla-clave-9";
const CLAVE_DARIO: &[u8] = b"dario-clave-7";
const CLAVE_DUENO: &[u8] = b"clave-del-dueno-1";

/// La política con que corren las pruebas: pocos intentos, esperas cortas y
/// una derivación barata (la de verdad cuesta 19 MiB y 2 pasadas por entrada).
const POLITICA_DE_PRUEBA: Politica = Politica {
    intentos: 3,
    espera_inicial_ms: 1_500,
    espera_maxima_ms: 6_000,
    largo_minimo: 8,
    memoria_kib: 256,
    pasadas: 2,
    carriles: 2,
};

fn lanzar_programa(
    ctx: &Ctx,
    inicio: &Inicio,
    programa: &str,
    nombre: &str,
    entregas: Vec<Entrega>,
) -> Result<Lanzado, Falla> {
    let p = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre == programa)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", programa), nv::Error::NoEncontrado))?;
    let largo = p.memoria.tamano().en("MemoriaTamano")?;
    let archivo = Archivo { nombre: programa, memoria: &p.memoria, desplazamiento: 0, largo };
    lanzar(ctx.grupo()?, nombre, &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar {}: {}: {}", programa, f.paso, f.detalle), f.error))
}

fn entrega_canal(canal: Canal, nombre: &str) -> Entrega {
    Entrega { manija: canal.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(nombre) }
}

/// Lanza `usuarios` con una conexión nueva anónima y una del dueño de la máquina con `archivos`.
fn lanzar_usuarios(ctx: &Ctx, inicio: &Inicio, arch: &ClienteArchivos) -> Result<(Lanzado, ClienteUsuarios), Falla> {
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let del_dueno = oka(arch.crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0), "conexión del dueño para usuarios")?;
    let entregas = vec![entrega_canal(suyo, NOMBRE_CANAL), entrega_canal(del_dueno.en_canal(), NOMBRE_ARCHIVOS)];
    let lanzado = lanzar_programa(ctx, inicio, PROGRAMA_USUARIOS, "usuarios", entregas)?;
    Ok((lanzado, ClienteUsuarios::nuevo(nuestro)))
}

fn leer_texto(c: &ClienteArchivos, ruta: &str) -> Result<String, Falla> {
    let b = oka(c.leer_todo(ruta), ruta)?;
    String::from_utf8(b).map_err(|_| Falla::texto(format!("«{}» no es texto UTF-8", ruta)))
}

/// Espera hasta `ms` a que se cumpla la condición.
fn espera<F: FnMut() -> Result<bool, Falla>>(ms: u64, mut condicion: F) -> Result<bool, Falla> {
    let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
    loop {
        if condicion()? {
            return Ok(true);
        }
        if limite.vencido() {
            return Ok(false);
        }
        hilo::dormir(Duracion::desde_ms(40));
    }
}

fn hex(bytes: &[u8]) -> String {
    contrasenas::a_hex(bytes)
}

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio) {
    informe.seccion("servicio de usuarios (base, contraseñas, sesiones y derechos)");
    informe.probar_con("Primitivas: BLAKE2b y Argon2id contra los vectores de los RFC, y contraseñas con sal", primitivas);
    let mut mundo: Option<Mundo> = None;
    informe.probar("Lanzar archivos y usuarios (ProcesoCrear, ProcesoCargar, ProcesoDarManija, ProcesoIniciar)", || {
        lanzar_todo(ctx, inicio, &mut mundo)
    });
    let Some(mut m) = mundo else { return };
    informe.probar_con("Arranque sin base: crea la del dueño de la máquina en lo temporal de archivos y lo dice", |d| arranque(&mut m, d));
    informe.probar_con("Entrar sin contraseña solo porque se marcó así; poner la primera contraseña (con los parámetros de verdad)", |d| dueno_pone_clave(&mut m, d));
    informe.probar_con("Política: intentos, esperas y costo de la derivación (solo con el derecho de administrar)", |d| politica(&mut m, d));
    informe.probar_con("Altas de usuarios y grupos: números únicos, nombres válidos, directorios de inicio", |d| altas(&mut m, d));
    informe.probar_con("Entrar con contraseña correcta e incorrecta (sin decir cuál de las dos falló)", |d| entrar(&mut m, d));
    informe.probar_con("Bloqueo tras intentos fallidos con espera que se cumple", |d| bloqueo_por_intentos(&mut m, d));
    informe.probar_con("Cuenta bloqueada, cuenta vencida y contraseña vencida", |d| bloqueada_y_vencimientos(&mut m, d));
    informe.probar_con("Cambio de contraseña: la vieja, el largo mínimo y la renovación de parámetros", |d| cambio_de_clave(&mut m, d));
    informe.probar_con("Archivos creados por cada usuario con su dueño y grupo; accesos negados y permitidos", |d| archivos_y_permisos(&mut m, d));
    informe.probar_con("Acceso por grupo: miembros adicionales entran, quien no es miembro no", |d| acceso_por_grupo(&mut m, d));
    informe.probar_con("Cambiar de usuario: con su contraseña o con permiso explícito; el dueño pide más", |d| cambiar_de_usuario(&mut m, d));
    informe.probar_con("Quien administra no puede hacerse dueño de la máquina", |d| administrar_no_es_ser_dueno(&mut m, d));
    informe.probar_con("Derechos con nombre: de un usuario y de un grupo, y el dueño los tiene todos", |d| derechos_con_nombre(&mut m, d));
    informe.probar_con("Testigos: otro servicio sabe quién es un programa sin recibir su sesión", |d| testigos(&mut m, d));
    informe.probar_con("Salir: la sesión y sus testigos dejan de valer", |d| salir(&mut m, d));
    informe.probar_con("Baja de usuario: cierra sus sesiones, no se reutiliza su número y sus archivos siguen siendo suyos", |d| baja(&mut m, d));
    informe.probar_con("Lo guardado: archivos de texto del servicio, sin contraseñas, que se leen de vuelta", |d| lo_guardado(&mut m, d));
    informe.probar_con("Segundo arranque: carga la base guardada y todo sigue valiendo", |d| segundo_arranque(&mut m, ctx, inicio, d));
    informe.probar_con("Estadísticas del servicio", |d| estadisticas(&mut m, d));
    // Ninguna otra pieza usa estos servicios: se terminan al acabar la sección.
    let _ = m.usuarios_lanzado.proceso.terminar(0);
    let _ = m.archivos_lanzado.proceso.terminar(0);
}

// ---------------------------------------------------------------------------
// Primitivas
// ---------------------------------------------------------------------------

fn primitivas(detalle: &mut Vec<String>) -> R {
    // BLAKE2b-512("abc"): RFC 7693, apéndice A.
    let abc = blake2b::resumen(64, &[b"abc"]);
    let esperado = "ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d17d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923";
    exigir(hex(&abc) == esperado, || format!("BLAKE2b-512(abc) dio {} y el RFC 7693 dice {}", hex(&abc), esperado))?;
    // El resumen no depende de cómo se parta la entrada.
    let partido = blake2b::resumen(64, &[b"a", b"", b"bc"]);
    exigir(partido == abc, || String::from("BLAKE2b da otro resumen si la entrada llega en trozos"))?;
    let largo: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    let (uno, dos) = largo.split_at(333);
    exigir(blake2b::resumen(32, &[&largo]) == blake2b::resumen(32, &[uno, dos]), || String::from("BLAKE2b de 1000 bytes cambia si se parte"))?;
    // Argon2id: vector de RFC 9106, sección 5.3 (copiado del texto del RFC, con
    // sus valores intermedios), con 4 carriles: cada uno corre en su hilo.
    let p = Parametros { memoria_kib: 32, pasadas: 3, carriles: 4 };
    let mut traza = Traza::default();
    let etiqueta = argon2::argon2id_con_traza(&[1u8; 32], &[2u8; 16], &[3u8; 8], &[4u8; 12], &p, 32, Some(&mut traza))
        .map_err(|e| Falla::texto(format!("{}", e)))?;
    let h0 = "2889de487eb42ae500c0007ed9252f1069eadec40d5765b485de6dc2437a67b8546a2f0acc1a0882db8fcf74714b472e94df421a5da1112ffa11434370a1e997";
    exigir(hex(&traza.h0) == h0, || format!("el resumen previo H0 del vector del RFC 9106 dio {} y el RFC dice {}", hex(&traza.h0), h0))?;
    // Al final de cada pasada: palabras 0 a 3 del bloque 0 y 124 a 127 del bloque 31.
    let intermedios: [([u64; 4], [u64; 4]); 3] = [
        (
            [0x6b2e09f10671bd43, 0xf69f5c27918a21be, 0xdea7810ea41290e1, 0x6787f7171870f893],
            [0x377fa81666dc7f2b, 0x50e586398a9c39c8, 0x6f732732a550924a, 0x81f88b28683ea8e5],
        ),
        (
            [0x3653ec9d01583df9, 0x69ef53a72d1e1fd3, 0x35635631744ab54f, 0x599512e96a37ab6e],
            [0x4d4b435cea35caa6, 0xc582210d99ad1359, 0xd087971b36fd6d77, 0xa55222a93754c692],
        ),
        (
            [0x942363968ce597a4, 0xa22448c0bdad5760, 0xa5f80662b6fa8748, 0xa0f9b9ce392f719f],
            [0xd723359b485f509b, 0xcb78824f42375111, 0x35bc8cc6e83b1875, 0x0b012846a40f346a],
        ),
    ];
    exigir(traza.pasadas.len() == 3, || format!("la traza trae {} pasadas y el RFC muestra 3", traza.pasadas.len()))?;
    for (i, (visto, esperado)) in traza.pasadas.iter().zip(intermedios.iter()).enumerate() {
        exigir(visto == esperado, || format!("después de la pasada {} los bloques son {:x?} y el RFC 9106 dice {:x?}", i, visto, esperado))?;
    }
    let esperado = "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659";
    exigir(hex(&etiqueta) == esperado, || format!("Argon2id (vector del RFC 9106) dio {} y el RFC dice {}", hex(&etiqueta), esperado))?;
    detalle.push(format!("Argon2id (RFC 9106, 5.3, 4 carriles en 4 hilos): H0, 3 pasadas y etiqueta {}", hex(&etiqueta)));
    // Los mismos datos con 1 carril (sin hilos) dan otra etiqueta, y repetir lo mismo con 4 carriles da la misma.
    let otra = argon2::argon2id(&[1u8; 32], &[2u8; 16], &[3u8; 8], &[4u8; 12], &Parametros { carriles: 1, ..p }, 32).map_err(|e| Falla::texto(format!("{}", e)))?;
    exigir(otra != etiqueta, || String::from("con 1 y con 4 carriles la etiqueta es la misma: el parámetro no cuenta"))?;
    let repetida = argon2::argon2id(&[1u8; 32], &[2u8; 16], &[3u8; 8], &[4u8; 12], &p, 32).map_err(|e| Falla::texto(format!("{}", e)))?;
    exigir(repetida == etiqueta, || String::from("repetir la derivación de 4 carriles dio otra etiqueta: los hilos dependen del orden en que corren"))?;
    // Etiquetas de más de 64 bytes (la construcción H' de varios resúmenes).
    let larga = argon2::argon2id(b"clave", &[7u8; 16], &[], &[], &Parametros { memoria_kib: 64, pasadas: 1, carriles: 1 }, 100)
        .map_err(|e| Falla::texto(format!("{}", e)))?;
    exigir(larga.len() == 100, || format!("la etiqueta de 100 bytes salió de {}", larga.len()))?;
    // Parámetros que no sirven.
    exigir(argon2::argon2id(b"x", &[0u8; 16], &[], &[], &Parametros { memoria_kib: 4, pasadas: 1, carriles: 1 }, 32) == Err(argon2::ErrorArgon2::MemoriaChica), || {
        String::from("Argon2id aceptó menos de 8 KiB")
    })?;
    exigir(argon2::argon2id(b"x", &[0u8; 4], &[], &[], &Parametros { memoria_kib: 64, pasadas: 1, carriles: 1 }, 32) == Err(argon2::ErrorArgon2::SalCorta), || {
        String::from("Argon2id aceptó una sal de 4 bytes")
    })?;
    // Contraseñas con sal.
    let chico = Parametros { memoria_kib: 64, pasadas: 2, carriles: 1 };
    let a = contrasenas::derivar_con_sal(b"hola mundo", &[9u8; 16], &chico).map_err(|e| Falla::texto(format!("{}", e)))?;
    exigir(a.starts_with("argon2id$v=19$m=64,t=2,p=1$"), || format!("texto guardado inesperado: {}", a))?;
    exigir(!a.contains("hola mundo"), || String::from("el texto guardado contiene la contraseña"))?;
    exigir(contrasenas::verificar(b"hola mundo", &a) == Ok(true), || String::from("la contraseña correcta no verifica"))?;
    exigir(contrasenas::verificar(b"hola mundO", &a) == Ok(false), || String::from("una contraseña distinta verifica"))?;
    exigir(contrasenas::verificar(b"", &a) == Ok(false), || String::from("la contraseña vacía verifica"))?;
    let b = contrasenas::derivar(b"hola mundo", &chico).map_err(|e| Falla::texto(format!("{}", e)))?;
    let c = contrasenas::derivar(b"hola mundo", &chico).map_err(|e| Falla::texto(format!("{}", e)))?;
    exigir(b != c && b != a, || String::from("dos derivaciones de la misma contraseña salieron iguales: la sal no cambia"))?;
    exigir(contrasenas::verificar(b"hola mundo", &b) == Ok(true) && contrasenas::verificar(b"hola mundo", &c) == Ok(true), || {
        String::from("una derivación con sal aleatoria no verifica")
    })?;
    exigir(!contrasenas::necesita_renovar(&a, &chico), || String::from("pide renovar lo que tiene los parámetros de ahora"))?;
    exigir(contrasenas::necesita_renovar(&a, &Parametros { memoria_kib: 128, ..chico }), || String::from("no pide renovar con otra memoria"))?;
    for malo in ["", "argon2id", "argon2i$v=19$m=64,t=2,p=1$00$00", "argon2id$v=18$m=64,t=2,p=1$00$00", "argon2id$v=19$m=64,t=2$0011223344556677$00112233", "argon2id$v=19$m=64,t=2,p=1$zz$00112233", "argon2id$v=19$m=999999999,t=2,p=1$0011223344556677$00112233"] {
        exigir(contrasenas::verificar(b"x", malo).is_err(), || format!("aceptó un texto guardado inválido: «{}»", malo))?;
    }
    // Comparación en tiempo constante.
    exigir(contrasenas::iguales_en_tiempo_constante(b"abc", b"abc") && !contrasenas::iguales_en_tiempo_constante(b"abc", b"abd") && !contrasenas::iguales_en_tiempo_constante(b"abc", b"ab"), || {
        String::from("la comparación en tiempo constante se equivoca")
    })?;
    exigir(contrasenas::de_hex(&contrasenas::a_hex(&[0, 1, 0xab, 0xff])) == Some(vec![0, 1, 0xab, 0xff]) && contrasenas::de_hex("0g").is_none() && contrasenas::de_hex("abc").is_none(), || {
        String::from("hexadecimal de ida y vuelta falla")
    })?;
    // Lo que cuesta una contraseña con los parámetros de verdad.
    let t = Instante::ahora();
    let real = contrasenas::derivar("una contraseña cualquiera".as_bytes(), &contrasenas::PARAMETROS_PREDETERMINADOS).map_err(|e| Falla::texto(format!("{}", e)))?;
    let derivar_ms = t.transcurrido();
    let t = Instante::ahora();
    exigir(contrasenas::verificar("una contraseña cualquiera".as_bytes(), &real) == Ok(true), || String::from("no verifica con los parámetros de verdad"))?;
    detalle.push(format!(
        "con 19 MiB, 2 pasadas y 1 carril: derivar tarda {} y verificar {}; texto guardado de {} bytes",
        derivar_ms,
        t.transcurrido(),
        real.len()
    ));
    Ok(dice(
        "comprobó BLAKE2b y Argon2id con los vectores de los RFC, la sal, la comparación y los textos inválidos",
        "bien; la derivación de verdad cabe en memoria",
    ))
}

// ---------------------------------------------------------------------------
// Servicios
// ---------------------------------------------------------------------------

fn lanzar_todo(ctx: &Ctx, inicio: &Inicio, salida: &mut Option<Mundo>) -> R {
    let t = Instante::ahora();
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let energia = ctx.raiz()?.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
    let grupo = ctx.grupo()?.duplicar_igual().en("ManijaDuplicar(grupo)")?;
    let entregas = vec![
        entrega_canal(suyo, archivos::NOMBRE_CANAL),
        Entrega { manija: energia.en_manija(), papel: papel::RECURSO, indice: TipoRecurso::Energia as u32, nombre: String::from(nv::energia::NOMBRE_ENTREGA) },
        Entrega { manija: grupo, papel: papel::GRUPO_RAIZ, indice: 0, nombre: String::new() },
    ];
    let archivos_lanzado = lanzar_programa(ctx, inicio, PROGRAMA_ARCHIVOS, "archivos", entregas)?;
    let arch = ClienteArchivos::nuevo(nuestro);
    let (cred, _) = oka(arch.credencial(), "credencial inicial de archivos")?;
    exigir(cred.todos_los_permisos, || String::from("la conexión inicial de archivos no es la del dueño de la máquina"))?;
    let (usuarios_lanzado, anonima) = lanzar_usuarios(ctx, inicio, &arch)?;
    let proceso = usuarios_lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
    *salida = Some(Mundo { archivos_lanzado, usuarios_lanzado, arch, anonima, dueno: None, ana: None, beto: None, carla: None });
    Ok(dice(
        "cargó archivos y usuarios (a este con su canal y la conexión del dueño con archivos) y los arrancó",
        format!("usuarios es el proceso {}; {}", proceso, t.transcurrido()),
    ))
}

fn arranque(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    // Usuarios arranca solo, pero lo primero que hace es leer la base: la
    // primera petición espera a que termine de crear la suya.
    let anon = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    niega(anon.yo(), ErrorUsuarios::SinSesion, "preguntar quién es una conexión sin sesión")?;
    // Los archivos de la base en la raíz en memoria de archivos, del servicio (número 1), 0o700 el directorio.
    let dir = oka(m.arch.atributos("/sistema/usuarios"), "atributos de /sistema/usuarios")?;
    exigir(dir.dueno == 1 && dir.grupo == 1 && dir.permisos == Permisos(0o700), || {
        format!("el directorio de la base es de {}:{} con permisos {:o}: se esperaba 1:1 y 700", dir.dueno, dir.grupo, dir.permisos.0)
    })?;
    for nombre in ["usuarios", "grupos"] {
        let a = oka(m.arch.atributos(&format!("/sistema/usuarios/{}", nombre)), nombre)?;
        exigir(a.dueno == 1 && a.permisos == Permisos(0o600), || format!("«{}» es de {} con permisos {:o}: se esperaba 1 y 600", nombre, a.dueno, a.permisos.0))?;
    }
    let texto = leer_texto(&m.arch, "/sistema/usuarios/usuarios")?;
    detalle.push(format!("usuarios: {}", texto.replace('\n', " | ")));
    exigir(texto.contains("dueno:0:0:") && texto.contains("usuarios:1:1:"), || format!("la base inicial no trae al dueño ni al servicio: {}", texto))?;
    let (cred, _) = oka(m.arch.credencial(), "credencial")?;
    let home = oka(m.arch.atributos("/inicio/dueno"), "directorio de inicio del dueño")?;
    exigir(home.dueno == 0 && cred.todos_los_permisos, || String::from("el directorio de inicio del dueño no es suyo"))?;
    // Lo que dice por pantalla lo escribe el propio servicio (con el nombre del
    // dueño y que está en lo temporal de archivos).
    let formato = oka(m.arch.info_volumen("/sistema/usuarios"), "información del volumen de la base")?.formato;
    exigir(formato == "memoria", || format!("la base quedó en un volumen «{}» y se esperaba la raíz en memoria", formato))?;
    Ok(dice("pidió quién es a una conexión anónima y miró los archivos de la base en archivos", "dueño (0) y servicio (1); directorio 700 del servicio; formato memoria"))
}

fn dueno_pone_clave(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let u = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    // El dueño está marcado sin contraseña: entra con cualquiera (aquí, vacía).
    let e = ok(u.entrar("dueno", b""), "entrar el dueño sin contraseña")?;
    detalle.push(format!("sesión {}: usuario {} ({}), grupo {}, dueño {}", e.info.sesion, e.info.nombre, e.info.uid, e.info.gid, e.info.dueno));
    exigir(e.info.dueno && e.info.uid == 0, || String::from("el dueño de la máquina no entró como dueño"))?;
    let (cred, _) = oka(e.archivos.credencial(), "credencial de la sesión")?;
    exigir(cred.todos_los_permisos && cred.usuario == 0, || format!("la conexión con archivos del dueño no tiene todos los permisos: {:?}", cred))?;
    niega(u.entrar("dueno", b""), ErrorUsuarios::YaHaySesion, "entrar dos veces con la misma conexión")?;
    let i = ok(u.info_usuario("dueno"), "info del dueño")?;
    exigir(i.contrasena == 1, || format!("el dueño debería estar marcado sin contraseña y dice {}", i.contrasena))?;
    // La primera contraseña, con los parámetros de verdad.
    let t = Instante::ahora();
    ok(u.cambiar_contrasena(b"", CLAVE_DUENO), "poner la primera contraseña")?;
    let tardo = t.transcurrido();
    let i = ok(u.info_usuario("dueno"), "info del dueño")?;
    exigir(i.contrasena == 2, || String::from("después de ponerle contraseña no figura con contraseña"))?;
    let texto = leer_texto(&m.arch, "/sistema/usuarios/usuarios")?;
    exigir(texto.contains("argon2id$v=19$m=19456,t=2,p=1$") && !texto.contains("clave-del-dueno-1"), || {
        String::from("la contraseña no se guardó como derivación de Argon2id con los parámetros por omisión")
    })?;
    // Ya no entra sin contraseña.
    let otra = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    niega(otra.entrar("dueno", b""), ErrorUsuarios::Credenciales, "entrar con la contraseña vacía después de ponerla")?;
    let e2 = ok(otra.entrar("dueno", CLAVE_DUENO), "entrar con la contraseña nueva")?;
    drop(e2);
    m.dueno = Some(Sesion { u, e });
    Ok(dice(
        "entró el dueño marcado sin contraseña, le puso una y comprobó que ya no entra sin ella",
        format!("cambiar la contraseña tardó {} (Argon2id de 19 MiB)", tardo),
    ))
}

fn politica(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta la sesión del dueño"))?;
    let p = ok(d.u.politica(), "leer la política")?;
    detalle.push(format!("por omisión: {:?}", p));
    exigir(p == Politica::PREDETERMINADA, || String::from("la política inicial no es la predeterminada"))?;
    // Alguien sin el derecho no la ve ni la cambia: se comprueba más adelante con usuarios comunes.
    niega(d.u.configurar_politica(&Politica { intentos: 0, ..POLITICA_DE_PRUEBA }), ErrorUsuarios::Invalido, "cero intentos")?;
    niega(d.u.configurar_politica(&Politica { memoria_kib: 8, carriles: 2, ..POLITICA_DE_PRUEBA }), ErrorUsuarios::Invalido, "memoria menor que 8 KiB por carril")?;
    niega(d.u.configurar_politica(&Politica { espera_maxima_ms: 1, ..POLITICA_DE_PRUEBA }), ErrorUsuarios::Invalido, "espera máxima menor que la inicial")?;
    let nueva = ok(d.u.configurar_politica(&POLITICA_DE_PRUEBA), "configurar la política de la prueba")?;
    exigir(nueva == POLITICA_DE_PRUEBA, || format!("la política quedó {:?}", nueva))?;
    // Se guarda con la base, en su propio archivo.
    let texto = leer_texto(&m.arch, "/sistema/usuarios/politica")?;
    detalle.push(format!("archivo de política: {}", texto.replace('\n', " | ")));
    exigir(texto.contains("intentos=3") && texto.contains("espera_inicial_ms=1500") && texto.contains("memoria_kib=256"), || {
        format!("el archivo de política no dice lo que se fijó: {}", texto)
    })?;
    let a = oka(m.arch.atributos("/sistema/usuarios/politica"), "atributos del archivo de política")?;
    exigir(a.dueno == 1 && a.permisos == Permisos(0o600), || format!("el archivo de política es de {} con {:o}: se esperaba 1 y 600", a.dueno, a.permisos.0))?;
    Ok(dice("leyó la política, rechazó valores que no sirven, fijó la de la prueba y vio que se guarda con la base", "3 intentos, 1,5 s de espera inicial, derivación de 256 KiB"))
}

fn altas(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta la sesión del dueño"))?;
    let u = &d.u;
    let nuevo = |nombre: &str, completo: &str| NuevoUsuario { nombre: String::from(nombre), completo: String::from(completo), ..NuevoUsuario::default() };
    let (ana, aviso) = ok(u.alta_usuario(&nuevo("ana", "Ana: López \\ Ruiz"), true), "alta de ana")?;
    exigir(aviso.is_empty(), || format!("aviso al dar de alta a ana: {}", aviso))?;
    let (beto, _) = ok(u.alta_usuario(&nuevo("beto", "Beto"), true), "alta de beto")?;
    let (carla, _) = ok(u.alta_usuario(&nuevo("carla", "Carla"), true), "alta de carla")?;
    let (dario, _) = ok(u.alta_usuario(&nuevo("dario", "Darío"), true), "alta de dario")?;
    detalle.push(format!("números: ana {}, beto {}, carla {}, dario {}", ana, beto, carla, dario));
    exigir(ana >= 1000 && beto == ana + 1 && carla == beto + 1 && dario == carla + 1, || String::from("los números de usuario no se dan de uno en uno desde 1000"))?;
    let info = ok(u.info_usuario("ana"), "info de ana")?;
    exigir(info.gid == ana && info.inicio == "/inicio/ana" && info.completo == "Ana: López \\ Ruiz" && info.contrasena == 0, || format!("datos de ana inesperados: {:?}", info))?;
    // Directorio de inicio creado, de su dueño y su grupo, 700.
    let h = oka(m.arch.atributos("/inicio/ana"), "directorio de inicio de ana")?;
    exigir(h.dueno == ana && h.grupo == ana && h.permisos == Permisos(0o700), || format!("el directorio de ana es de {}:{} con {:o}", h.dueno, h.grupo, h.permisos.0))?;
    // Nombres y números.
    niega(u.alta_usuario(&nuevo("ana", ""), false), ErrorUsuarios::YaExiste, "alta con un nombre repetido")?;
    let largo = "a".repeat(33);
    for malo in ["", "Ana", "1ana", "-ana", "ana maria", "ana:x", "ñandú", largo.as_str()] {
        niega(u.alta_usuario(&nuevo(malo, ""), false), ErrorUsuarios::NombreInvalido, &format!("nombre «{}»", malo))?;
    }
    niega(u.alta_usuario(&NuevoUsuario { uid: Some(ana), ..nuevo("otro", "") }, false), ErrorUsuarios::NumeroEnUso, "número de usuario repetido")?;
    niega(u.alta_usuario(&NuevoUsuario { gid: Some(777), ..nuevo("otro", "") }, false), ErrorUsuarios::NoExiste, "grupo principal que no existe")?;
    niega(u.alta_usuario(&NuevoUsuario { inicio: String::from("relativo"), ..nuevo("otro", "") }, false), ErrorUsuarios::Invalido, "directorio de inicio relativo")?;
    // Un número de sistema pedido a mano.
    let (sis, _) = ok(u.alta_usuario(&NuevoUsuario { uid: Some(500), ..nuevo("sistema1", "") }, false), "alta con número 500")?;
    exigir(sis == 500, || format!("pidió el 500 y recibió {}", sis))?;
    ok(u.baja_usuario("sistema1"), "baja de sistema1")?;
    ok(u.baja_grupo("sistema1"), "baja del grupo propio de sistema1")?;
    // Grupos.
    let equipo = ok(u.alta_grupo("equipo", None), "alta del grupo equipo")?;
    let operadores = ok(u.alta_grupo("operadores", None), "alta del grupo operadores")?;
    let suplantadores = ok(u.alta_grupo("suplantadores", Some(4000)), "alta del grupo suplantadores con número")?;
    detalle.push(format!("grupos: equipo {}, operadores {}, suplantadores {}", equipo, operadores, suplantadores));
    exigir(suplantadores == 4000 && equipo != operadores && equipo >= 1000, || String::from("números de grupo inesperados"))?;
    niega(u.alta_grupo("equipo", None), ErrorUsuarios::YaExiste, "grupo repetido")?;
    niega(u.alta_grupo("otro", Some(equipo)), ErrorUsuarios::NumeroEnUso, "número de grupo repetido")?;
    niega(u.alta_grupo("MAL", None), ErrorUsuarios::NombreInvalido, "nombre de grupo inválido")?;
    ok(u.agregar_miembro("equipo", "ana"), "ana en equipo")?;
    ok(u.agregar_miembro("equipo", "beto"), "beto en equipo")?;
    ok(u.agregar_miembro("operadores", "beto"), "beto en operadores")?;
    ok(u.agregar_miembro("suplantadores", "ana"), "ana en suplantadores")?;
    niega(u.agregar_miembro("equipo", "nadie"), ErrorUsuarios::NoExiste, "miembro que no existe")?;
    niega(u.agregar_miembro("nada", "ana"), ErrorUsuarios::NoExiste, "grupo que no existe")?;
    niega(u.quitar_miembro("equipo", "carla"), ErrorUsuarios::NoExiste, "quitar a quien no es miembro")?;
    let g = ok(u.info_grupo("equipo"), "info del grupo")?;
    exigir(g.miembros == vec![ana, beto], || format!("miembros de equipo: {:?}", g.miembros))?;
    let i = ok(u.info_usuario("beto"), "info de beto")?;
    exigir(i.grupos == vec![equipo, operadores], || format!("grupos adicionales de beto: {:?}", i.grupos))?;
    // Un grupo que es el principal de alguien no se da de baja.
    niega(u.baja_grupo("ana"), ErrorUsuarios::EnUso, "baja del grupo principal de ana")?;
    ok(u.renombrar_grupo("operadores", "operaciones"), "renombrar el grupo")?;
    ok(u.renombrar_grupo("operaciones", "operadores"), "volver el nombre")?;
    // Las contraseñas de los usuarios, puestas por quien administra.
    for (n, c) in [("ana", CLAVE_ANA), ("beto", CLAVE_BETO), ("carla", CLAVE_CARLA), ("dario", CLAVE_DARIO)] {
        ok(u.fijar_contrasena(n, c), "fijar contraseña")?;
    }
    niega(u.fijar_contrasena("ana", b"corta"), ErrorUsuarios::ContrasenaCorta(8), "contraseña de 5 bytes")?;
    let todos = ok(u.listar_usuarios(), "listar usuarios")?;
    let nombres: Vec<&str> = todos.iter().map(|i| i.nombre.as_str()).collect();
    detalle.push(format!("usuarios: {:?}", nombres));
    exigir(nombres == ["dueno", "usuarios", "ana", "beto", "carla", "dario"], || format!("la lista de usuarios por número es {:?}", nombres))?;
    let grupos = ok(u.listar_grupos(), "listar grupos")?;
    exigir(grupos.len() == 9, || {
        format!("se esperaban 9 grupos (dueno, usuarios, los de ana, beto, carla y dario, equipo, operadores y suplantadores) y hay {}", grupos.len())
    })?;
    Ok(dice("dio de alta usuarios y grupos y probó nombres y números", "números únicos desde 1000; el 500 pedido a mano; directorios de inicio 700"))
}

fn sesion(m: &Mundo, nombre: &str, clave: &[u8]) -> Result<Sesion, Falla> {
    let u = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    let e = ok(u.entrar(nombre, clave), &format!("entrar «{}»", nombre))?;
    Ok(Sesion { u, e })
}

fn entrar(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let ana = sesion(m, "ana", CLAVE_ANA)?;
    let (cred, delegar) = oka(ana.e.archivos.credencial(), "credencial de ana")?;
    detalle.push(format!("ana: sesión {}, credencial {} grupo {} adicionales {:?} todos los permisos {}", ana.e.info.sesion, cred.usuario, cred.grupo, cred.grupos_adicionales(), cred.todos_los_permisos));
    exigir(!cred.todos_los_permisos && !delegar && cred.usuario == ana.e.info.uid && cred.grupo == ana.e.info.gid, || format!("credencial de ana inesperada: {:?}", cred))?;
    exigir(cred.grupos_adicionales() == ana.e.info.grupos.as_slice() && cred.grupos_adicionales().len() == 2, || String::from("los grupos adicionales de la credencial no son los de la sesión"))?;
    // Nombre o contraseña incorrectos: el mismo error, no dice cuál.
    let otra = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    let mala = otra.entrar("ana", b"no es la contrasena").err().ok_or_else(|| Falla::texto("entró con la contraseña equivocada"))?;
    let sin_usuario = otra.entrar("nadie", CLAVE_ANA).err().ok_or_else(|| Falla::texto("entró un usuario que no existe"))?;
    exigir(mala.es(ErrorUsuarios::Credenciales) && sin_usuario.es(ErrorUsuarios::Credenciales) && mala == sin_usuario, || {
        format!("contraseña equivocada dio «{}» y usuario inexistente dio «{}»: tienen que ser iguales", mala, sin_usuario)
    })?;
    niega(otra.entrar("ana", b""), ErrorUsuarios::Credenciales, "contraseña vacía de quien tiene una")?;
    niega(otra.entrar("", b"x"), ErrorUsuarios::Credenciales, "nombre vacío")?;
    // Una cuenta sin contraseña de ninguna clase no entra.
    ok(m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?.u.alta_usuario(&NuevoUsuario { nombre: String::from("sinclave"), ..NuevoUsuario::default() }, false), "alta de sinclave")?;
    niega(otra.entrar("sinclave", b""), ErrorUsuarios::Credenciales, "cuenta que no tiene contraseña")?;
    niega(otra.entrar("sinclave", b"cualquiera"), ErrorUsuarios::Credenciales, "cuenta que no tiene contraseña, con una contraseña")?;
    // La cuenta del servicio y la de «sin contraseña» marcada a propósito.
    niega(otra.entrar("usuarios", b""), ErrorUsuarios::Credenciales, "entrar como el servicio")?;
    ok(m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?.u.cambiar_usuario("sinclave", &CambiosUsuario { sin_contrasena: Some(true), ..CambiosUsuario::default() }), "marcar sin contraseña")?;
    let s = ok(otra.entrar("sinclave", b""), "entrar sin contraseña marcada a propósito")?;
    drop(s);
    ok(otra.salir(), "salir de sinclave")?;
    ok(m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?.u.baja_usuario("sinclave"), "baja de sinclave")?;
    m.ana = Some(ana);
    Ok(dice("entró ana, probó contraseña equivocada, usuario que no existe, cuenta sin contraseña y la del servicio", "bien; el error de nombre y de contraseña es el mismo"))
}

/// Los milisegundos de espera que dice un intento, o una falla si no es una espera.
fn espera_de<T>(r: S<T>, que: &str) -> Result<u64, Falla> {
    match r {
        Err(e) => match e.usuarios() {
            Some(ErrorUsuarios::Esperar(ms)) => Ok(ms),
            _ => Err(Falla::texto(format!("{}: se esperaba una espera y llegó «{}»", que, e))),
        },
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba una espera y entró", que))),
    }
}

fn bloqueo_por_intentos(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?;
    // Quien adivina contraseñas viene de un origen y la dueña de la cuenta de otro: cada
    // conexión dice de dónde viene quien intenta entrar por ella.
    let atacante = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?.con_origen("red:198.51.100.9");
    let duena = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?.con_origen("terminal-1");
    for i in 1..=3 {
        niega(atacante.entrar("dario", b"mala-clave-1"), ErrorUsuarios::Credenciales, &format!("intento fallido {}", i))?;
    }
    // Pasados los intentos, el origen que falló espera, aun con la contraseña buena.
    let espera = espera_de(atacante.entrar("dario", CLAVE_DARIO), "la 4.ª entrada del atacante, con la contraseña correcta")?;
    detalle.push(format!("el origen que falló 3 veces recibe «Esperar({} ms)» aun con la contraseña correcta", espera));
    exigir(espera > 0 && espera <= 1_500, || format!("la espera dice {} ms y se esperaba hasta 1500", espera))?;
    // Intentar durante la espera no la alarga ni cuenta como otro fallo.
    let durante = espera_de(atacante.entrar("dario", b"mala-clave-1"), "un intento durante la espera")?;
    exigir(durante <= espera, || format!("intentar durante la espera la alargó: de {} a {} ms", espera, durante))?;
    // Otra conexión del mismo origen comparte la espera.
    let del_mismo_origen = ok(atacante.abrir_conexion(), "ABRIR_CONEXION")?;
    espera_de(del_mismo_origen.entrar("dario", CLAVE_DARIO), "otra conexión del mismo origen")?;
    // LO QUE IMPORTA: la dueña legítima, desde otro origen, entra sin esperar nada.
    let propia = ok(duena.entrar("dario", CLAVE_DARIO), "dario entra desde otro origen mientras el atacante espera")?;
    exigir(propia.info.nombre == "dario", || String::from("entró otro usuario"))?;
    let i = ok(d.u.info_usuario("dario"), "info de dario")?;
    exigir(i.fallos == 3 && i.espera_restante_ms > 0, || format!("quien administra ve {} fallos y {} ms de espera", i.fallos, i.espera_restante_ms))?;
    detalle.push(format!("quien administra ve {} fallos anotados y {} ms de espera del origen más castigado", i.fallos, i.espera_restante_ms));
    // La entrada acertada de un origen no borra los fallos de otro.
    exigir(ok(d.u.info_usuario("dario"), "info de dario")?.fallos == 3, || String::from("la entrada de la dueña borró los fallos del atacante"))?;
    ok(duena.salir(), "salir de la sesión de dario")?;
    // Los demás usuarios no se afectan, ni siquiera desde el origen que falló.
    let carla = ok(atacante.entrar("carla", CLAVE_CARLA), "carla entra desde el origen del atacante")?;
    drop(carla);
    ok(atacante.salir(), "salir")?;
    // Se cumple la espera: el atacante puede intentar de nuevo; el siguiente fallo duplica la espera.
    hilo::dormir(Duracion::desde_ms(espera + 250));
    niega(atacante.entrar("dario", b"mala-clave-2"), ErrorUsuarios::Credenciales, "fallo después de la espera")?;
    let segunda = espera_de(atacante.entrar("dario", CLAVE_DARIO), "la espera tras otro fallo")?;
    detalle.push(format!("primera espera {} ms; después de otro fallo, {} ms (se duplica)", espera, segunda));
    exigir(segunda > 1_500 && segunda <= 3_000, || format!("la segunda espera es de {} ms y debía duplicarse (1500 a 3000)", segunda))?;
    // El tope: con espera inicial de 400 ms y máxima de 1000, el tercer fallo con espera sin tope sería de 1600.
    let mut p = ok(d.u.politica(), "política")?;
    let de_prueba = p;
    p.intentos = 2;
    p.espera_inicial_ms = 400;
    p.espera_maxima_ms = 1_000;
    ok(d.u.configurar_politica(&p), "política con tope bajo")?;
    let tope = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?.con_origen("tope");
    for _ in 0..2 {
        niega(tope.entrar("dario", b"mala-clave-3"), ErrorUsuarios::Credenciales, "fallo para llegar al tope")?;
    }
    let e1 = espera_de(tope.entrar("dario", CLAVE_DARIO), "primera espera de la prueba del tope")?;
    exigir(e1 <= 400, || format!("con 2 intentos y 400 ms, la espera es de {} ms", e1))?;
    hilo::dormir(Duracion::desde_ms(e1 + 150));
    niega(tope.entrar("dario", b"mala-clave-3"), ErrorUsuarios::Credenciales, "fallo después de la primera espera")?;
    let e2 = espera_de(tope.entrar("dario", CLAVE_DARIO), "segunda espera de la prueba del tope")?;
    exigir(e2 > 400 && e2 <= 800, || format!("la segunda espera es de {} ms y debía ser de 400 a 800", e2))?;
    hilo::dormir(Duracion::desde_ms(e2 + 150));
    niega(tope.entrar("dario", b"mala-clave-3"), ErrorUsuarios::Credenciales, "fallo después de la segunda espera")?;
    let e3 = espera_de(tope.entrar("dario", CLAVE_DARIO), "tercera espera de la prueba del tope")?;
    detalle.push(format!("esperas con tope de 1000 ms: {} ms, {} ms y {} ms (sin tope la tercera sería de 1600)", e1, e2, e3));
    exigir(e3 > 800 && e3 <= 1_000, || format!("la tercera espera es de {} ms y el tope es de 1000 (sin tope serían 1600)", e3))?;
    ok(d.u.configurar_politica(&de_prueba), "volver a la política de la prueba")?;
    // Un nombre que no existe se castiga igual: la espera no dice qué cuentas hay.
    let sondeo = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?.con_origen("sondeo");
    for _ in 0..3 {
        niega(sondeo.entrar("fantasma", b"cualquiera-1"), ErrorUsuarios::Credenciales, "fallo con un nombre que no existe")?;
    }
    let inventada = espera_de(sondeo.entrar("fantasma", b"cualquiera-1"), "la espera de un nombre que no existe")?;
    exigir(inventada > 0 && inventada <= 1_500, || format!("el nombre que no existe espera {} ms", inventada))?;
    // El texto de origen se comprueba.
    let largo = "x".repeat(65);
    let raro = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?.con_origen(&largo);
    niega(raro.entrar("dario", CLAVE_DARIO), ErrorUsuarios::Invalido, "origen de 65 bytes")?;
    let control = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?.con_origen("a\nb");
    niega(control.entrar("dario", CLAVE_DARIO), ErrorUsuarios::Invalido, "origen con un salto de línea")?;
    // Quien administra levanta las esperas de todos los orígenes.
    ok(d.u.cambiar_usuario("dario", &CambiosUsuario { reiniciar_fallos: true, ..CambiosUsuario::default() }), "reiniciar los fallos de dario")?;
    let i = ok(d.u.info_usuario("dario"), "info de dario")?;
    exigir(i.fallos == 0 && i.espera_restante_ms == 0, || format!("tras reiniciar quedan {} fallos y {} ms", i.fallos, i.espera_restante_ms))?;
    drop(ok(atacante.entrar("dario", CLAVE_DARIO), "el origen castigado entra tras reiniciar los fallos")?);
    ok(atacante.salir(), "salir")?;
    let e = ok(d.u.estadisticas(), "estadísticas")?;
    exigir(e.esperas_impuestas >= 5 && e.origenes_anotados >= 1, || format!("el servicio cuenta {} esperas y {} orígenes anotados", e.esperas_impuestas, e.origenes_anotados))?;
    Ok(dice(
        "un origen falló tres veces y esperó, la dueña entró desde otro sin esperar, la espera se duplica hasta un tope, un nombre inventado se castiga igual y quien administra la levanta",
        format!("{} esperas impuestas, {} orígenes anotados", e.esperas_impuestas, e.origenes_anotados),
    ))
}

fn bloqueada_y_vencimientos(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?;
    let u = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    // Cuenta bloqueada: ni con la contraseña correcta; y se cierran las sesiones que tenía.
    let dario = ok(u.entrar("dario", CLAVE_DARIO), "entrar dario")?;
    ok(d.u.cambiar_usuario("dario", &CambiosUsuario { bloqueado: Some(true), ..CambiosUsuario::default() }), "bloquear a dario")?;
    niega(u.yo(), ErrorUsuarios::SinSesion, "la sesión de quien se bloquea")?;
    niega_a(dario.archivos.atributos("/inicio"), ErrorArchivos::Revocada, "la conexión con archivos de quien se bloquea")?;
    drop(dario);
    let v = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    niega(v.entrar("dario", CLAVE_DARIO), ErrorUsuarios::CuentaBloqueada, "entrar con la cuenta bloqueada")?;
    niega(v.entrar("dario", b"mala-clave-9"), ErrorUsuarios::Credenciales, "contraseña mala en una cuenta bloqueada no dice que está bloqueada")?;
    ok(d.u.cambiar_usuario("dario", &CambiosUsuario { bloqueado: Some(false), reiniciar_fallos: true, ..CambiosUsuario::default() }), "desbloquear a dario")?;
    drop(ok(v.entrar("dario", CLAVE_DARIO), "entrar desbloqueado")?);
    // El dueño de la máquina no se bloquea.
    niega(d.u.cambiar_usuario("dueno", &CambiosUsuario { bloqueado: Some(true), ..CambiosUsuario::default() }), ErrorUsuarios::EsDueno, "bloquear al dueño")?;
    // Cuenta vencida (el segundo 1 de 1970 ya pasó) y por vencer (lejos en el futuro).
    ok(d.u.cambiar_usuario("dario", &CambiosUsuario { cuenta_vence: Some(1), ..CambiosUsuario::default() }), "vencer la cuenta")?;
    let w = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    niega(w.entrar("dario", CLAVE_DARIO), ErrorUsuarios::CuentaVencida, "entrar con la cuenta vencida")?;
    ok(d.u.cambiar_usuario("dario", &CambiosUsuario { cuenta_vence: Some(4_000_000_000), ..CambiosUsuario::default() }), "cuenta que vence en 2096")?;
    drop(ok(w.entrar("dario", CLAVE_DARIO), "entrar con la cuenta por vencer")?);
    ok(w.salir(), "salir")?;
    ok(d.u.cambiar_usuario("dario", &CambiosUsuario { cuenta_vence: Some(0), ..CambiosUsuario::default() }), "quitar el vencimiento")?;
    // Contraseña vencida: no entra, pero puede cambiarla sin sesión con la vieja.
    ok(d.u.cambiar_usuario("dario", &CambiosUsuario { contrasena_vence: Some(1), ..CambiosUsuario::default() }), "vencer la contraseña")?;
    niega(w.entrar("dario", CLAVE_DARIO), ErrorUsuarios::ContrasenaVencida, "entrar con la contraseña vencida")?;
    niega(w.cambiar_contrasena_de("dario", b"no-es-la-vieja", b"dario-clave-nueva"), ErrorUsuarios::Credenciales, "cambiar sin saber la vieja")?;
    ok(w.cambiar_contrasena_de("dario", CLAVE_DARIO, b"dario-clave-nueva"), "cambiar la contraseña vencida sin sesión")?;
    let s = ok(w.entrar("dario", b"dario-clave-nueva"), "entrar con la nueva")?;
    drop(s);
    let i = ok(d.u.info_usuario("dario"), "info de dario")?;
    detalle.push(format!("dario: cambió la contraseña en el segundo {}, vence {}", i.contrasena_cambiada, i.contrasena_vence));
    exigir(i.contrasena_cambiada > 0 && i.contrasena_vence == 0, || {
        format!("con la contraseña nueva el vencimiento debía borrarse y vence {}", i.contrasena_vence)
    })?;
    // Una vigencia hace que la contraseña nueva venza sola dentro de N días.
    ok(d.u.cambiar_usuario("dario", &CambiosUsuario { vigencia_dias: Some(30), ..CambiosUsuario::default() }), "vigencia de 30 días")?;
    ok(d.u.fijar_contrasena("dario", CLAVE_DARIO), "fijar la contraseña de dario")?;
    let i = ok(d.u.info_usuario("dario"), "info de dario")?;
    exigir(i.contrasena_vence - i.contrasena_cambiada == 30 * 86_400, || format!("vence {} s después y se esperaban 30 días", i.contrasena_vence - i.contrasena_cambiada))?;
    ok(d.u.cambiar_usuario("dario", &CambiosUsuario { vigencia_dias: Some(0), contrasena_vence: Some(0), ..CambiosUsuario::default() }), "quitar la vigencia")?;
    Ok(dice("bloqueó, venció la cuenta y la contraseña de dario y los levantó", "bien; la contraseña vencida se cambia sin sesión con la vieja"))
}

fn cambio_de_clave(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?;
    let carla = sesion(m, "carla", CLAVE_CARLA)?;
    niega(carla.u.cambiar_contrasena(b"no es", b"carla-nueva-01"), ErrorUsuarios::Credenciales, "cambiar sin la vieja correcta")?;
    niega(carla.u.cambiar_contrasena(CLAVE_CARLA, b"corta"), ErrorUsuarios::ContrasenaCorta(8), "contraseña nueva de 5 bytes")?;
    niega(carla.u.cambiar_contrasena(CLAVE_CARLA, b""), ErrorUsuarios::ContrasenaCorta(8), "contraseña nueva vacía")?;
    ok(carla.u.cambiar_contrasena(CLAVE_CARLA, b"carla-nueva-01"), "cambiar la contraseña")?;
    let v = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    niega(v.entrar("carla", CLAVE_CARLA), ErrorUsuarios::Credenciales, "entrar con la contraseña de antes")?;
    drop(ok(v.entrar("carla", b"carla-nueva-01"), "entrar con la nueva")?);
    ok(carla.u.cambiar_contrasena(b"carla-nueva-01", CLAVE_CARLA), "volver a la contraseña de antes")?;
    // Quien no administra no fija la de otro.
    niega(carla.u.fijar_contrasena("ana", b"robada-robada"), ErrorUsuarios::SinDerecho, "fijar la contraseña de otro sin el derecho")?;
    // El mínimo es de la política.
    let mut p = ok(d.u.politica(), "política")?;
    p.largo_minimo = 12;
    ok(d.u.configurar_politica(&p), "mínimo de 12")?;
    niega(carla.u.cambiar_contrasena(CLAVE_CARLA, b"once-poco-1"), ErrorUsuarios::ContrasenaCorta(12), "11 bytes con mínimo de 12")?;
    ok(carla.u.cambiar_contrasena(CLAVE_CARLA, b"doce-caracteres-ok"), "18 bytes con mínimo de 12")?;
    ok(carla.u.cambiar_contrasena(b"doce-caracteres-ok", CLAVE_CARLA), "volver a la de antes")?;
    p.largo_minimo = 8;
    ok(d.u.configurar_politica(&p), "mínimo de 8")?;
    ok(d.u.fijar_contrasena("carla", CLAVE_CARLA), "restablecer la de carla")?;
    // Renovación: lo derivado con otros parámetros se vuelve a derivar al entrar.
    let antes = leer_texto(&m.arch, "/sistema/usuarios/usuarios")?;
    exigir(antes.contains("argon2id$v=19$m=19456,t=2,p=1$"), || String::from("la contraseña del dueño ya no tiene los parámetros de verdad antes de entrar"))?;
    let otra = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    drop(ok(otra.entrar("dueno", CLAVE_DUENO), "entrar el dueño con la política barata")?);
    let despues = leer_texto(&m.arch, "/sistema/usuarios/usuarios")?;
    let linea = despues.lines().find(|l| l.starts_with("dueno:")).unwrap_or("");
    detalle.push(format!("línea del dueño después de entrar: …{}", &linea[linea.find("argon2id").unwrap_or(0)..]));
    exigir(linea.contains("argon2id$v=19$m=256,t=2,p=2$"), || String::from("al entrar con otros parámetros la contraseña no se volvió a derivar con los de ahora"))?;
    // Con la opción de cerrar las demás sesiones: la de quien cambia sigue y las otras se revocan.
    let otra_de_carla = sesion(m, "carla", CLAVE_CARLA)?;
    ok(carla.u.cambiar_contrasena_con(CLAVE_CARLA, b"carla-nueva-01", true), "cambiar la contraseña cerrando las otras sesiones")?;
    niega(otra_de_carla.u.yo(), ErrorUsuarios::SinSesion, "la otra sesión de carla tras cambiar la contraseña cerrando las otras")?;
    niega_a(otra_de_carla.e.archivos.atributos("/inicio"), ErrorArchivos::Revocada, "la conexión con archivos de la otra sesión")?;
    exigir(ok(carla.u.yo(), "la sesión que cambió la contraseña")?.nombre == "carla", || String::from("la sesión que cambió la contraseña se cerró"))?;
    oka(carla.e.archivos.atributos("/inicio"), "la conexión con archivos de la sesión que cambió la contraseña")?;
    ok(carla.u.cambiar_contrasena(b"carla-nueva-01", CLAVE_CARLA), "volver a la contraseña de antes")?;
    // Sin la opción, las otras siguen.
    let tercera = sesion(m, "carla", CLAVE_CARLA)?;
    ok(carla.u.cambiar_contrasena(CLAVE_CARLA, CLAVE_CARLA), "cambiar sin cerrar las otras")?;
    exigir(ok(tercera.u.yo(), "otra sesión sin la opción")?.nombre == "carla", || String::from("cambiar la contraseña sin la opción cerró otra sesión"))?;
    oka(tercera.e.archivos.atributos("/inicio"), "archivos de otra sesión sin la opción")?;
    // Sin sesión (contraseña vencida): cierra todas las del usuario, porque esta conexión no tiene la suya.
    let suelta = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    ok(suelta.cambiar_contrasena_de_con("carla", CLAVE_CARLA, CLAVE_CARLA, true), "cambiar la contraseña de una cuenta sin sesión cerrando sesiones")?;
    niega(carla.u.yo(), ErrorUsuarios::SinSesion, "una sesión de carla tras cambiarle la contraseña sin sesión")?;
    niega(tercera.u.yo(), ErrorUsuarios::SinSesion, "la otra sesión de carla tras cambiarle la contraseña sin sesión")?;
    niega_a(tercera.e.archivos.atributos("/inicio"), ErrorArchivos::Revocada, "archivos de la otra sesión")?;
    // Quien administra fija la contraseña y cierra las sesiones de esa cuenta.
    let por_admin = sesion(m, "carla", CLAVE_CARLA)?;
    ok(d.u.fijar_contrasena_con("carla", CLAVE_CARLA, true), "fijar la contraseña cerrando las sesiones")?;
    niega(por_admin.u.yo(), ErrorUsuarios::SinSesion, "la sesión de carla tras fijarle la contraseña cerrando sesiones")?;
    niega_a(por_admin.e.archivos.atributos("/inicio"), ErrorArchivos::Revocada, "archivos de la sesión que cerró quien administra")?;
    detalle.push(String::from("cambiar o fijar la contraseña con la opción de cerrar sesiones revoca las conexiones con archivos de las demás"));
    drop(carla);
    Ok(dice("cambió contraseñas con la vieja, probó el mínimo de la política, cerró las demás sesiones al cambiarla y vio renovarse una derivación con otros parámetros", "bien"))
}

fn archivos_y_permisos(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let ana = m.ana.as_ref().ok_or_else(|| Falla::texto("falta la sesión de ana"))?;
    let beto = sesion(m, "beto", CLAVE_BETO)?;
    let carla = sesion(m, "carla", CLAVE_CARLA)?;
    // Cada uno crea un archivo en su casa; el servicio de archivos le pone su dueño y su grupo.
    for (s, nombre) in [(ana, "ana"), (&beto, "beto"), (&carla, "carla")] {
        let ruta = format!("/inicio/{}/nota.txt", nombre);
        oka(s.e.archivos.escribir_archivo(&ruta, nombre.as_bytes(), 0o640), &ruta)?;
        let a = oka(s.e.archivos.atributos(&ruta), &ruta)?;
        detalle.push(format!("{}: dueño {} grupo {} permisos {:o}", ruta, a.dueno, a.grupo, a.permisos.0));
        exigir(a.dueno == s.e.info.uid && a.grupo == s.e.info.gid && a.permisos == Permisos(0o640), || {
            format!("«{}» quedó de {}:{} con {:o}", ruta, a.dueno, a.grupo, a.permisos.0)
        })?;
    }
    // Lo propio, sí; lo ajeno, no (las casas son 700).
    exigir(oka(ana.e.archivos.leer_todo("/inicio/ana/nota.txt"), "ana lee lo suyo")? == b"ana", || String::from("ana no lee su archivo"))?;
    niega_a(beto.e.archivos.leer_todo("/inicio/ana/nota.txt"), ErrorArchivos::SinPermiso, "beto lee la casa de ana")?;
    niega_a(beto.e.archivos.directorio("/inicio/ana"), ErrorArchivos::SinPermiso, "beto lista la casa de ana")?;
    niega_a(carla.e.archivos.crear("/inicio/ana/intruso", 0o644).map(|_| ()), ErrorArchivos::SinPermiso, "carla crea en la casa de ana")?;
    niega_a(carla.e.archivos.borrar("/inicio/ana/nota.txt"), ErrorArchivos::SinPermiso, "carla borra de la casa de ana")?;
    niega_a(beto.e.archivos.cambiar("/inicio/ana/nota.txt", &Cambios { permisos: Some(Permisos(0o777)), ..Cambios::NINGUNO }, false), ErrorArchivos::SinPermiso, "beto cambia permisos de ana")?;
    // La casa de otro no se puede ni atravesar, pero «/inicio» sí se lista.
    let casas = oka(carla.e.archivos.directorio("/inicio"), "listar /inicio")?;
    exigir(casas.len() >= 4, || format!("/inicio muestra {} casas", casas.len()))?;
    // Una vez con todos los permisos, no: nadie sin la marca monta ni configura.
    niega_a(ana.e.archivos.montar_temporal("/inicio/ana", 0, &archivos::OpcionesMontar::default()), ErrorArchivos::SinPermiso, "ana monta")?;
    niega_a(ana.e.archivos.crear_conexion(&Credencial::nueva(ana.e.info.uid + 1, 1), 0).map(|_| ()), ErrorArchivos::SinPermiso, "ana toma la credencial de beto")?;
    niega_a(ana.e.archivos.crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0).map(|_| ()), ErrorArchivos::SinPermiso, "ana toma todos los permisos")?;
    // La base de usuarios es del servicio: ni siquiera se ve desde una sesión común.
    niega_a(ana.e.archivos.leer_todo("/sistema/usuarios/usuarios"), ErrorArchivos::SinPermiso, "ana lee la base de usuarios")?;
    niega_a(ana.e.archivos.directorio("/sistema/usuarios"), ErrorArchivos::SinPermiso, "ana lista el directorio de la base")?;
    // El dueño de la máquina, que lo puede todo, sí.
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?;
    exigir(oka(d.e.archivos.leer_todo("/inicio/beto/nota.txt"), "el dueño lee la casa de beto")? == b"beto", || String::from("el dueño no lee"))?;
    m.beto = Some(beto);
    m.carla = Some(carla);
    Ok(dice("tres usuarios crearon archivos en su casa y probaron lo ajeno", "cada archivo con el dueño y el grupo de su creador; lo ajeno, SinPermiso; la base del servicio, cerrada"))
}

fn acceso_por_grupo(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let ana = m.ana.as_ref().ok_or_else(|| Falla::texto("falta ana"))?;
    let beto = m.beto.as_ref().ok_or_else(|| Falla::texto("falta beto"))?;
    let carla = m.carla.as_ref().ok_or_else(|| Falla::texto("falta carla"))?;
    // `ana` no administra: no puede dar de alta grupos.
    niega(ana.u.alta_grupo("x", None), ErrorUsuarios::SinDerecho, "ana da de alta un grupo sin el derecho de administrar")?;
    let g = ok(m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?.u.info_grupo("equipo"), "info de equipo")?;
    let gid = g.gid;
    // Ana comparte parte de su casa con el grupo equipo: es miembro, así que puede darle ese grupo.
    oka(ana.e.archivos.cambiar("/inicio/ana", &Cambios { grupo: Some(gid), permisos: Some(Permisos(0o750)), ..Cambios::NINGUNO }, false), "ana comparte su casa con equipo")?;
    oka(ana.e.archivos.escribir_archivo("/inicio/ana/equipo.txt", b"del equipo", 0o660), "crear equipo.txt")?;
    oka(ana.e.archivos.cambiar("/inicio/ana/equipo.txt", &Cambios { grupo: Some(gid), ..Cambios::NINGUNO }, false), "equipo.txt del grupo equipo")?;
    exigir(oka(beto.e.archivos.leer_todo("/inicio/ana/equipo.txt"), "beto lee")? == b"del equipo", || String::from("beto no lee lo del grupo"))?;
    let f = oka(beto.e.archivos.abrir_escritura("/inicio/ana/equipo.txt"), "beto abre para escribir")?;
    oka(f.escribir_en(0, b"DEL EQUIPO"), "beto escribe")?;
    drop(f);
    exigir(oka(ana.e.archivos.leer_todo("/inicio/ana/equipo.txt"), "ana lee")? == b"DEL EQUIPO", || String::from("ana no ve lo que escribió beto"))?;
    // Beto, con r-x en la casa, lista pero no crea; carla, que no es del grupo, no entra.
    oka(beto.e.archivos.directorio("/inicio/ana"), "beto lista la casa de ana")?;
    niega_a(beto.e.archivos.crear("/inicio/ana/de-beto", 0o644).map(|_| ()), ErrorArchivos::SinPermiso, "beto crea en la casa (solo r-x)")?;
    niega_a(carla.e.archivos.leer_todo("/inicio/ana/equipo.txt"), ErrorArchivos::SinPermiso, "carla no es del grupo")?;
    niega_a(carla.e.archivos.directorio("/inicio/ana"), ErrorArchivos::SinPermiso, "carla lista la casa")?;
    // Ana no puede dar un grupo del que no es miembro.
    niega_a(
        ana.e.archivos.cambiar("/inicio/ana/nota.txt", &Cambios { grupo: Some(4000 + 5), ..Cambios::NINGUNO }, false),
        ErrorArchivos::SinPermiso,
        "ana da un grupo del que no es miembro",
    )?;
    // Sacar a beto del grupo se nota en la sesión nueva, no en la que ya tenía (la credencial se fija al entrar).
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?;
    ok(d.u.quitar_miembro("equipo", "beto"), "sacar a beto de equipo")?;
    exigir(oka(beto.e.archivos.leer_todo("/inicio/ana/equipo.txt"), "la sesión de beto sigue con su credencial de antes")? == b"DEL EQUIPO", || String::from("la sesión de beto perdió el grupo a media sesión"))?;
    let beto2 = sesion(m, "beto", CLAVE_BETO)?;
    niega_a(beto2.e.archivos.leer_todo("/inicio/ana/equipo.txt"), ErrorArchivos::SinPermiso, "beto, ya sin el grupo, en una sesión nueva")?;
    ok(d.u.agregar_miembro("equipo", "beto"), "volver a meter a beto")?;
    detalle.push(String::from("la credencial de una sesión se fija al entrar: sacar a alguien de un grupo vale para sus sesiones nuevas"));
    Ok(dice("compartió la casa con un grupo y probó miembro, no miembro y la baja del miembro", "bien"))
}

fn cambiar_de_usuario(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    // Beto y carla no pueden ser otro sin contraseña; con la contraseña del otro, sí.
    let carla = m.carla.as_ref().ok_or_else(|| Falla::texto("falta carla"))?;
    niega(carla.u.cambiar_de_usuario("beto", None).map(|_| ()), ErrorUsuarios::SinDerecho, "cambiar a otro sin contraseña ni permiso")?;
    niega(carla.u.cambiar_de_usuario("beto", Some(b"mala-clave-0")).map(|_| ()), ErrorUsuarios::Credenciales, "cambiar con la contraseña equivocada")?;
    niega(carla.u.cambiar_de_usuario("dueno", None).map(|_| ()), ErrorUsuarios::SinDerecho, "pedir al dueño sin su contraseña ni permiso")?;
    niega(carla.u.cambiar_de_usuario("dueno", Some(b"no-es-del-dueno")).map(|_| ()), ErrorUsuarios::Credenciales, "pedir al dueño con la contraseña de otro")?;
    let como_beto = ok(carla.u.cambiar_de_usuario("beto", Some(CLAVE_BETO)), "cambiar a beto con su contraseña")?;
    exigir(como_beto.info.nombre == "beto" && como_beto.usuarios.yo().is_ok(), || String::from("la nueva sesión no es la de beto"))?;
    let (cred, _) = oka(como_beto.archivos.credencial(), "credencial")?;
    exigir(cred.usuario == como_beto.info.uid && !cred.todos_los_permisos, || format!("la credencial de la nueva sesión: {:?}", cred))?;
    // La sesión de carla sigue siendo de carla.
    exigir(ok(carla.u.yo(), "yo")?.nombre == "carla", || String::from("la sesión de carla cambió"))?;
    // Con la contraseña del dueño, la credencial del dueño de la máquina.
    let como_dueno = ok(carla.u.cambiar_de_usuario("dueno", Some(CLAVE_DUENO)), "pedir al dueño con su contraseña")?;
    let (cred, _) = oka(como_dueno.archivos.credencial(), "credencial del dueño")?;
    exigir(cred.todos_los_permisos && como_dueno.info.dueno, || format!("no es la credencial del dueño: {:?}", cred))?;
    detalle.push(String::from("con la contraseña del dueño, carla tiene una sesión con todos los permisos: es la contraseña del dueño, no carla, quien lo permite"));
    drop(como_dueno);
    // Ana está en «suplantadores», con el derecho de suplantar escrito en el grupo.
    let ana = m.ana.as_ref().ok_or_else(|| Falla::texto("falta ana"))?;
    niega(ana.u.cambiar_de_usuario("beto", None).map(|_| ()), ErrorUsuarios::SinDerecho, "suplantar antes de que el grupo tenga el derecho")?;
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?;
    ok(d.u.dar_derecho(&Sujeto::Grupo(String::from("suplantadores")), nombres_de_derechos::SUPLANTAR), "dar el derecho de suplantar al grupo")?;
    let como_beto = ok(ana.u.cambiar_de_usuario("beto", None), "ana cambia a beto con el permiso del grupo")?;
    exigir(como_beto.info.nombre == "beto", || String::from("ana no quedó como beto"))?;
    // Eso no alcanza para el dueño de la máquina.
    niega(ana.u.cambiar_de_usuario("dueno", None).map(|_| ()), ErrorUsuarios::SinDerecho, "suplantar al dueño solo con el derecho de suplantar")?;
    // Ni para una cuenta bloqueada.
    niega(ana.u.cambiar_de_usuario("usuarios", None).map(|_| ()), ErrorUsuarios::CuentaBloqueada, "suplantar la cuenta del servicio")?;
    niega(ana.u.cambiar_de_usuario("nadie", None).map(|_| ()), ErrorUsuarios::NoExiste, "suplantar a quien no existe")?;
    ok(d.u.quitar_derecho(&Sujeto::Grupo(String::from("suplantadores")), nombres_de_derechos::SUPLANTAR), "quitar el derecho")?;
    niega(ana.u.cambiar_de_usuario("beto", None).map(|_| ()), ErrorUsuarios::SinDerecho, "suplantar con el derecho quitado (vale al momento)")?;
    Ok(dice("cambió de usuario con contraseña y con permiso explícito de un grupo; el dueño pide su contraseña o su derecho", "bien"))
}

fn administrar_no_es_ser_dueno(m: &mut Mundo, _detalle: &mut Vec<String>) -> R {
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?;
    let carla = m.carla.as_ref().ok_or_else(|| Falla::texto("falta carla"))?;
    niega(carla.u.alta_grupo("nuevo", None), ErrorUsuarios::SinDerecho, "dar de alta un grupo sin el derecho de administrar")?;
    niega(carla.u.listar_usuarios(), ErrorUsuarios::SinDerecho, "listar sin el derecho de administrar")?;
    niega(carla.u.politica(), ErrorUsuarios::SinDerecho, "ver la política sin el derecho")?;
    niega(carla.u.estadisticas(), ErrorUsuarios::SinDerecho, "estadísticas sin el derecho")?;
    niega(carla.u.info_usuario("ana"), ErrorUsuarios::SinDerecho, "ver a otro sin el derecho")?;
    exigir(ok(carla.u.info_usuario("carla"), "verse a sí misma")?.nombre == "carla", || String::from("no se ve a sí misma"))?;
    ok(d.u.dar_derecho(&Sujeto::Usuario(String::from("carla")), nombres_de_derechos::ADMINISTRAR), "dar a carla el derecho de administrar")?;
    // Con ese derecho administra, pero no puede subirse a dueño ni tocar al dueño.
    ok(carla.u.alta_grupo("de-carla", None), "carla da de alta un grupo")?;
    ok(carla.u.baja_grupo("de-carla"), "carla da de baja su grupo")?;
    niega(carla.u.dar_derecho(&Sujeto::Usuario(String::from("carla")), nombres_de_derechos::DUENO), ErrorUsuarios::SinDerecho, "darse el derecho de ser el dueño")?;
    niega(carla.u.fijar_contrasena("dueno", b"clave-robada-1"), ErrorUsuarios::SinDerecho, "fijar la contraseña del dueño")?;
    niega(carla.u.cambiar_usuario("dueno", &CambiosUsuario { inicio: Some(String::from("/tmp")), ..CambiosUsuario::default() }), ErrorUsuarios::SinDerecho, "cambiar los datos del dueño")?;
    niega(carla.u.baja_usuario("dueno"), ErrorUsuarios::EsDueno, "dar de baja al dueño")?;
    // Un grupo con el derecho de ser el dueño: no se le suma gente sin ser el dueño.
    let grupo_dueno = "duenos";
    let gid_dueno = ok(d.u.alta_grupo(grupo_dueno, None), "grupo para el derecho de ser el dueño")?;
    ok(d.u.dar_derecho(&Sujeto::Grupo(String::from(grupo_dueno)), nombres_de_derechos::DUENO), "dar el derecho al grupo")?;
    niega(carla.u.agregar_miembro(grupo_dueno, "carla"), ErrorUsuarios::SinDerecho, "meterse en un grupo que da el derecho de ser el dueño")?;
    niega(carla.u.cambiar_usuario("carla", &CambiosUsuario { gid: Some(gid_dueno), ..CambiosUsuario::default() }), ErrorUsuarios::SinDerecho, "ponerse de principal un grupo que da el derecho de ser el dueño")?;
    ok(d.u.baja_grupo(grupo_dueno), "baja del grupo de prueba")?;
    ok(d.u.quitar_derecho(&Sujeto::Usuario(String::from("carla")), nombres_de_derechos::ADMINISTRAR), "quitar a carla el derecho de administrar")?;
    niega(carla.u.alta_grupo("otro", None), ErrorUsuarios::SinDerecho, "administrar con el derecho ya quitado")?;
    Ok(dice("dio a carla el derecho de administrar y probó que no llega a ser dueña", "bien; quitárselo vale al momento"))
}

fn derechos_con_nombre(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?;
    let beto = m.beto.as_ref().ok_or_else(|| Falla::texto("falta beto"))?;
    let carla = m.carla.as_ref().ok_or_else(|| Falla::texto("falta carla"))?;
    // Un derecho de un grupo: beto está en operadores.
    ok(d.u.dar_derecho(&Sujeto::Grupo(String::from("operadores")), nombres_de_derechos::APAGAR), "apagar a operadores")?;
    ok(d.u.dar_derecho(&Sujeto::Usuario(String::from("carla")), nombres_de_derechos::MONTAR), "montar a carla")?;
    ok(d.u.dar_derecho(&Sujeto::Usuario(String::from("carla")), "impresora.usar"), "un derecho de otro servicio")?;
    niega(d.u.dar_derecho(&Sujeto::Usuario(String::from("carla")), "Mal Nombre"), ErrorUsuarios::NombreInvalido, "nombre de derecho inválido")?;
    niega(d.u.dar_derecho(&Sujeto::Usuario(String::from("nadie")), "x.y"), ErrorUsuarios::NoExiste, "derecho a quien no existe")?;
    niega(d.u.quitar_derecho(&Sujeto::Usuario(String::from("carla")), "no.lo.tiene"), ErrorUsuarios::NoExiste, "quitar el que no tiene")?;
    exigir(ok(beto.u.tiene_derecho(nombres_de_derechos::APAGAR), "beto apaga")?, || String::from("beto no tiene el derecho de su grupo"))?;
    exigir(!ok(carla.u.tiene_derecho(nombres_de_derechos::APAGAR), "carla apaga")?, || String::from("carla tiene un derecho que no es suyo"))?;
    exigir(ok(carla.u.tiene_derecho(nombres_de_derechos::MONTAR), "carla monta")?, || String::from("carla no tiene el suyo"))?;
    exigir(!ok(beto.u.tiene_derecho(nombres_de_derechos::MONTAR), "beto monta")?, || String::from("beto tiene el de carla"))?;
    let (dueno, lista) = ok(carla.u.derechos(), "derechos de carla")?;
    detalle.push(format!("derechos escritos de carla: {:?}", lista));
    exigir(!dueno && lista == ["impresora.usar", "volumenes.montar"], || format!("derechos de carla: {:?}", lista))?;
    let (dueno, _) = ok(d.u.derechos(), "derechos del dueño")?;
    exigir(dueno, || String::from("el dueño no figura como dueño"))?;
    // El dueño de la máquina los tiene todos, incluso los que nadie inventó.
    exigir(ok(d.u.tiene_derecho("cualquier.cosa"), "el dueño")?, || String::from("el dueño no tiene un derecho cualquiera"))?;
    // Quitar un derecho vale al momento para las sesiones abiertas.
    ok(d.u.quitar_derecho(&Sujeto::Grupo(String::from("operadores")), nombres_de_derechos::APAGAR), "quitar el derecho al grupo")?;
    exigir(!ok(beto.u.tiene_derecho(nombres_de_derechos::APAGAR), "beto apaga")?, || String::from("beto conserva un derecho que se le quitó"))?;
    ok(d.u.dar_derecho(&Sujeto::Grupo(String::from("operadores")), nombres_de_derechos::APAGAR), "volver a dar")?;
    Ok(dice("dio y quitó derechos con nombre a un usuario y a un grupo", "bien; valen al momento en las sesiones abiertas; el dueño los tiene todos"))
}

fn testigos(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let ana = m.ana.as_ref().ok_or_else(|| Falla::texto("falta ana"))?;
    let beto = m.beto.as_ref().ok_or_else(|| Falla::texto("falta beto"))?;
    // Un programa de ana y uno de beto entregan cada uno un testigo a «otro servicio».
    let t_ana = ok(ana.u.testigo(), "testigo de ana")?;
    let t_beto = ok(beto.u.testigo(), "testigo de beto")?;
    // El otro servicio tiene su propia conexión con usuarios; lo que el programa diga de sí no cuenta.
    let servicio_b = ok(m.anonima.abrir_conexion(), "conexión del otro servicio")?;
    let de_ana = ok(servicio_b.verificar(t_ana.canal(), Some(nombres_de_derechos::APAGAR)), "verificar el testigo de ana")?;
    let de_beto = ok(servicio_b.verificar(t_beto.canal(), Some(nombres_de_derechos::APAGAR)), "verificar el testigo de beto")?;
    detalle.push(format!("testigo de ana: {} ({}), apagar {}; testigo de beto: {} ({}), apagar {}", de_ana.nombre, de_ana.uid, de_ana.tiene, de_beto.nombre, de_beto.uid, de_beto.tiene));
    exigir(de_ana.nombre == "ana" && !de_ana.tiene && de_beto.nombre == "beto" && de_beto.tiene, || String::from("el servicio no supo quién era cada programa"))?;
    exigir(de_ana.sesion == ana.e.info.sesion, || String::from("el testigo no es de la sesión de ana"))?;
    // También sirve presentar la conexión de la sesión misma (el servicio la recibe de quien se la dé).
    let por_sesion = ok(servicio_b.verificar(ana.u.canal(), None), "verificar la sesión misma")?;
    exigir(por_sesion.nombre == "ana", || String::from("no reconoció la conexión de la sesión"))?;
    // El testigo solo consulta.
    exigir(ok(t_beto.yo(), "yo por el testigo")?.nombre == "beto", || String::from("el testigo no dice quién es"))?;
    exigir(ok(t_beto.tiene_derecho(nombres_de_derechos::APAGAR), "derecho por el testigo")?, || String::from("el testigo no dice el derecho"))?;
    niega(t_beto.alta_grupo("x", None), ErrorUsuarios::SinDerecho, "administrar con un testigo")?;
    niega(t_beto.testigo().map(|_| ()), ErrorUsuarios::SinDerecho, "pedir otro testigo con un testigo")?;
    niega(t_beto.cambiar_de_usuario("ana", None).map(|_| ()), ErrorUsuarios::SinDerecho, "cambiar de usuario con un testigo")?;
    niega(t_beto.cambiar_contrasena(CLAVE_BETO, b"nueva-nueva-1"), ErrorUsuarios::SinDerecho, "cambiar la contraseña con un testigo")?;
    niega(t_beto.salir(), ErrorUsuarios::SinDerecho, "salir con un testigo")?;
    // Lo que no es de usuarios no se reconoce: un canal cualquiera, uno anónimo o uno inventado.
    let (a, _b) = Canal::crear().en("CanalCrear")?;
    niega(servicio_b.verificar(&a, None), ErrorUsuarios::NoExiste, "presentar un canal que no es de usuarios")?;
    niega(servicio_b.verificar(m.anonima.canal(), None), ErrorUsuarios::SinSesion, "presentar una conexión anónima")?;
    // Una conexión anónima no sabe quién es, diga lo que diga.
    niega(m.anonima.yo(), ErrorUsuarios::SinSesion, "la conexión anónima pregunta quién es")?;
    drop(t_ana);
    Ok(dice("dos programas entregaron un testigo; el otro servicio los distinguió y consultó un derecho", "bien; un testigo no administra ni da testigos"))
}

fn salir(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let s = sesion(m, "dario", CLAVE_DARIO)?;
    let testigo = ok(s.u.testigo(), "testigo de dario")?;
    let otro = ok(m.anonima.abrir_conexion(), "otro servicio")?;
    exigir(ok(otro.verificar(testigo.canal(), None), "verificar antes de salir")?.nombre == "dario", || String::from("no reconoció a dario"))?;
    // Lo que el programa tiene con archivos antes de salir: un archivo abierto, uno mapeado y una conexión copia.
    oka(s.e.archivos.escribir_archivo("/inicio/dario/antes-de-salir", b"contenido", 0o600), "dario escribe")?;
    let abierto = oka(s.e.archivos.abrir_lectura("/inicio/dario/antes-de-salir"), "dario abre")?;
    let mapeado = oka(abierto.mapear(false), "dario mapea")?;
    let copia = oka(s.e.archivos.crear_conexion(&oka(s.e.archivos.credencial(), "credencial")?.0, 0), "dario crea una copia de su conexión")?;
    let mapeos_antes = oka(m.arch.estadisticas(), "estadísticas de archivos")?.mapeos;
    ok(s.u.salir(), "salir")?;
    niega(s.u.yo(), ErrorUsuarios::SinSesion, "preguntar tras salir")?;
    // Salir revoca la conexión con archivos que se dio al entrar: el programa conserva el
    // canal, pero ya no puede nada con él; lo que tenía abierto y mapeado se cerró.
    niega_a(s.e.archivos.atributos("/inicio/dario"), ErrorArchivos::Revocada, "usar la conexión con archivos después de salir")?;
    niega_a(s.e.archivos.leer_todo("/inicio/dario/antes-de-salir"), ErrorArchivos::Revocada, "leer sus archivos después de salir")?;
    let mut buf = [0u8; 4];
    niega_a(abierto.leer(&mut buf).map(|_| ()), ErrorArchivos::Revocada, "leer el archivo que tenía abierto")?;
    niega_a(copia.credencial().map(|_| ()), ErrorArchivos::Revocada, "la copia de su conexión")?;
    let mapeos_despues = oka(m.arch.estadisticas(), "estadísticas de archivos")?.mapeos;
    exigir(mapeos_despues + 1 == mapeos_antes && mapeado.tamano > 0, || format!("había {} mapeos y quedan {}: salir no quitó el mapeo", mapeos_antes, mapeos_despues))?;
    // Se puede preguntar a archivos por el texto del error: dice qué pasó.
    let texto = match s.e.archivos.leer_todo("/inicio/dario/antes-de-salir") {
        Err(archivos::ErrorServicio::Archivos { texto, .. }) => texto,
        otro => return Err(Falla::texto(format!("se esperaba un error de archivos y llegó {:?}", otro.map(|_| ())))),
    };
    detalle.push(format!("tras salir, archivos dice: {}", texto));
    drop(abierto);
    niega(otro.verificar(testigo.canal(), None), ErrorUsuarios::NoExiste, "verificar el testigo de una sesión terminada")?;
    exigir(testigo.yo().is_err(), || String::from("el testigo de una sesión terminada sigue contestando"))?;
    niega(s.u.salir(), ErrorUsuarios::SinSesion, "salir sin sesión")?;
    // Con la misma conexión se puede volver a entrar (con otro usuario también).
    let e = ok(s.u.entrar("carla", CLAVE_CARLA), "entrar otra vez por la misma conexión")?;
    exigir(e.info.nombre == "carla", || String::from("no entró como carla"))?;
    // La nueva sesión tiene su propia conexión con archivos, que sí vale.
    oka(e.archivos.atributos("/inicio/carla"), "la conexión con archivos de la sesión nueva")?;
    // Cerrar la conexión con usuarios también cierra la sesión y revoca su conexión con archivos.
    let propia = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    let de_ana = ok(propia.entrar("ana", CLAVE_ANA), "ana entra por una conexión que se va a cerrar")?;
    oka(de_ana.archivos.atributos("/inicio/ana"), "ana usa su conexión con archivos")?;
    drop(propia);
    let revocada = espera(2000, || Ok(m.arch.atributos("/").is_ok() && de_ana.archivos.atributos("/inicio/ana").is_err()))?;
    exigir(revocada, || String::from("al cerrarse la conexión con usuarios no se revocó la conexión con archivos de su sesión"))?;
    niega_a(de_ana.archivos.atributos("/inicio/ana"), ErrorArchivos::Revocada, "la conexión con archivos tras cerrar la de usuarios")?;
    Ok(dice(
        "salió, comprobó que la sesión, el testigo y la conexión con archivos (con lo que tenía abierto y mapeado) dejaron de valer, y que cerrar la conexión con usuarios hace lo mismo",
        "bien",
    ))
}

fn baja(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?;
    let (uid, _) = ok(d.u.alta_usuario(&NuevoUsuario { nombre: String::from("temporal"), ..NuevoUsuario::default() }, true), "alta de temporal")?;
    ok(d.u.fijar_contrasena("temporal", b"temporal-clave-1"), "contraseña de temporal")?;
    let t = sesion(m, "temporal", b"temporal-clave-1")?;
    let gid_propio = t.e.info.gid;
    oka(t.e.archivos.escribir_archivo("/inicio/temporal/dato", b"mio", 0o600), "temporal escribe")?;
    ok(d.u.baja_usuario("temporal"), "baja de temporal")?;
    niega(t.u.yo(), ErrorUsuarios::SinSesion, "la sesión de quien se dio de baja")?;
    niega_a(t.e.archivos.atributos("/inicio/temporal"), ErrorArchivos::Revocada, "la conexión con archivos de quien se dio de baja")?;
    let v = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    niega(v.entrar("temporal", b"temporal-clave-1"), ErrorUsuarios::Credenciales, "entrar después de la baja")?;
    niega(d.u.info_usuario("temporal"), ErrorUsuarios::NoExiste, "info del que se dio de baja")?;
    niega(d.u.baja_usuario("temporal"), ErrorUsuarios::NoExiste, "baja repetida")?;
    // Sus archivos siguen siendo de ese número.
    let a = oka(m.arch.atributos("/inicio/temporal/dato"), "atributos de lo que dejó")?;
    exigir(a.dueno == uid && a.grupo == gid_propio, || format!("lo que dejó quedó de {}:{}", a.dueno, a.grupo))?;
    // El número no se reutiliza: el que sigue es mayor.
    let (siguiente, _) = ok(d.u.alta_usuario(&NuevoUsuario { nombre: String::from("posterior"), ..NuevoUsuario::default() }, false), "alta de posterior")?;
    detalle.push(format!("temporal era el {}; posterior recibió el {}", uid, siguiente));
    exigir(siguiente > uid, || format!("posterior recibió el número {}, que no es mayor que el de temporal ({})", siguiente, uid))?;
    ok(d.u.baja_usuario("posterior"), "baja de posterior")?;
    ok(d.u.baja_grupo("posterior"), "baja del grupo propio de posterior")?;
    // Su grupo propio queda (los archivos siguen teniéndolo) hasta que se quite a propósito.
    ok(d.u.baja_grupo("temporal"), "baja del grupo propio de temporal")?;
    // Al dueño y al servicio no se les da de baja.
    niega(d.u.baja_usuario("dueno"), ErrorUsuarios::EsDueno, "baja del dueño")?;
    niega(d.u.baja_usuario("usuarios"), ErrorUsuarios::EnUso, "baja de la cuenta del servicio")?;
    niega(d.u.baja_grupo("usuarios"), ErrorUsuarios::EnUso, "baja del grupo del servicio")?;
    niega(d.u.cambiar_usuario("usuarios", &CambiosUsuario { bloqueado: Some(false), ..CambiosUsuario::default() }), ErrorUsuarios::EnUso, "desbloquear la cuenta del servicio")?;
    Ok(dice("dio de baja a un usuario con sesión abierta", "sesión cerrada, número sin reutilizar, sus archivos siguen con su número"))
}

fn lo_guardado(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let usuarios_txt = leer_texto(&m.arch, "/sistema/usuarios/usuarios")?;
    let grupos_txt = leer_texto(&m.arch, "/sistema/usuarios/grupos")?;
    let politica_txt = leer_texto(&m.arch, "/sistema/usuarios/politica")?;
    for linea in usuarios_txt.lines().chain(grupos_txt.lines()).chain(politica_txt.lines()) {
        detalle.push(format!("{}", if linea.len() > 150 { &linea[..150] } else { linea }));
    }
    for clave in ["contraseña de ana", "beto-1234-xyz", "carla-clave-9", "dario-clave-7", "clave-del-dueno-1", "temporal-clave-1"] {
        exigir(!usuarios_txt.contains(clave) && !grupos_txt.contains(clave), || format!("la contraseña «{}» está escrita en la base", clave))?;
    }
    let base = formato::base_desde_texto(&usuarios_txt, &grupos_txt, Some(&politica_txt))
        .map_err(|e| Falla::texto(format!("la base guardada no se lee de vuelta: {}", e)))?;
    exigir(base.politica == POLITICA_DE_PRUEBA, || format!("la política guardada es {:?} y la última que se fijó es {:?}", base.politica, POLITICA_DE_PRUEBA))?;
    exigir(politica_txt.contains("intentos=3") && politica_txt.contains("memoria_kib=256"), || format!("el archivo de política no dice lo que se fijó: {}", politica_txt))?;
    // Los fallos de contraseña no se guardan: son de memoria, por origen.
    exigir(!usuarios_txt.contains("fallos") && usuarios_txt.lines().skip(1).all(|l| formato::campos(l).is_ok_and(|c| c.len() == 13)), || String::from("el archivo de usuarios guarda más campos de los que debe"))?;
    let ana = base.usuario("ana").ok_or_else(|| Falla::texto("ana no está en la base guardada"))?;
    exigir(ana.completo == "Ana: López \\ Ruiz", || format!("el nombre completo de ana, con «:» y «\\», volvió como «{}»", ana.completo))?;
    exigir(base.usuario("temporal").is_none() && base.usuario("beto").is_some() && base.grupo("suplantadores").is_some_and(|g| g.gid == 4000), || {
        String::from("la base guardada no refleja los cambios")
    })?;
    // Lo que se guarda sin pasar por el servicio no se acepta si no cuadra.
    exigir(formato::base_desde_texto("basura", &grupos_txt, Some(&politica_txt)).is_err(), || String::from("aceptó un archivo de usuarios sin encabezado"))?;
    let sin_dueno = usuarios_txt.replace(":bd:", ":b:").replace(":d:", "::");
    exigir(formato::base_desde_texto(&sin_dueno, &grupos_txt, Some(&politica_txt)).is_err(), || String::from("aceptó una base sin dueño de la máquina"))?;
    let repetido = format!("{}{}\n", usuarios_txt, usuarios_txt.lines().find(|l| l.starts_with("ana:")).unwrap_or(""));
    exigir(formato::base_desde_texto(&repetido, &grupos_txt, Some(&politica_txt)).is_err(), || String::from("aceptó un usuario repetido"))?;
    // Sin el archivo de política se toma la de fábrica; con uno que no sirve, no se acepta la base.
    let sin_politica = formato::base_desde_texto(&usuarios_txt, &grupos_txt, None).map_err(|e| Falla::texto(format!("sin archivo de política: {}", e)))?;
    exigir(sin_politica.politica == Politica::PREDETERMINADA, || String::from("sin archivo de política no se tomó la de fábrica"))?;
    let malas = [
        ("sin encabezado", politica_txt.replacen("#nuvarok-politica", "#otra", 1)),
        ("versión 9", politica_txt.replacen("#nuvarok-politica 1", "#nuvarok-politica 9", 1)),
        ("falta una clave", politica_txt.replace("pasadas=2\n", "")),
        ("clave repetida", format!("{}intentos=4\n", politica_txt)),
        ("clave desconocida", format!("{}colores=3\n", politica_txt)),
        ("cero intentos", politica_txt.replace("intentos=3", "intentos=0")),
        ("espera máxima menor que la inicial", politica_txt.replace("espera_maxima_ms=6000", "espera_maxima_ms=5")),
        ("valor que no es número", politica_txt.replace("carriles=2", "carriles=dos")),
        ("línea sin igual", format!("{}intentos\n", politica_txt)),
    ];
    for (que, texto) in malas.iter() {
        exigir(formato::base_desde_texto(&usuarios_txt, &grupos_txt, Some(texto)).is_err(), || format!("aceptó una política mala: {}", que))?;
    }
    exigir(formato::politica_desde_texto(&formato::politica_a_texto(&Politica::PREDETERMINADA)) == Ok(Politica::PREDETERMINADA), || {
        String::from("la política de fábrica no sobrevive a escribirla y leerla")
    })?;
    // El siguiente número libre se guarda con la base.
    exigir(usuarios_txt.lines().next().is_some_and(|l| l.contains("siguiente=1")), || String::from("la base no guarda el siguiente número libre"))?;
    Ok(dice(
        "leyó los archivos que guarda el servicio y los volvió a leer con el formato",
        format!("{} usuarios y {} grupos, y la política; ninguna contraseña en claro", base.usuarios.len(), base.grupos.len()),
    ))
}

fn segundo_arranque(m: &mut Mundo, ctx: &Ctx, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    // Termina el servicio y arranca otro sobre el mismo `archivos`: carga la base que había.
    let _ = m.usuarios_lanzado.proceso.terminar(0);
    m.dueno = None;
    m.ana = None;
    m.beto = None;
    m.carla = None;
    let (lanzado, anonima) = lanzar_usuarios(ctx, inicio, &m.arch)?;
    m.usuarios_lanzado = lanzado;
    m.anonima = anonima;
    let u = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    // Las contraseñas, los grupos y los números siguen.
    let ana = ok(u.entrar("ana", CLAVE_ANA), "ana entra con la base cargada")?;
    exigir(ana.info.grupos.len() == 2, || format!("ana tiene {:?} de grupos adicionales", ana.info.grupos))?;
    let otra = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    niega(otra.entrar("ana", b"no es la contrasena"), ErrorUsuarios::Credenciales, "la contraseña mala sigue sin entrar")?;
    let d = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?;
    let e = ok(d.entrar("dueno", CLAVE_DUENO), "el dueño entra con su contraseña")?;
    exigir(e.info.dueno, || String::from("el dueño de la base cargada no es dueño"))?;
    let lista = ok(d.listar_usuarios(), "listar")?;
    let nombres: Vec<&str> = lista.iter().map(|i| i.nombre.as_str()).collect();
    detalle.push(format!("usuarios de la base cargada: {:?}", nombres));
    exigir(nombres == ["dueno", "usuarios", "ana", "beto", "carla", "dario"], || format!("la base cargada tiene {:?}", nombres))?;
    // El siguiente número no retrocede.
    let (nuevo, _) = ok(d.alta_usuario(&NuevoUsuario { nombre: String::from("tras-reinicio"), ..NuevoUsuario::default() }, false), "alta tras el reinicio")?;
    let carla = ok(d.info_usuario("carla"), "info de carla")?;
    exigir(nuevo > carla.uid + 2, || format!("el número {} tras el reinicio no sigue al contador guardado (carla es {})", nuevo, carla.uid))?;
    ok(d.baja_usuario("tras-reinicio"), "baja")?;
    // La política se guardó con la base: el servicio nuevo tiene la que se fijó, no la de fábrica.
    let p = ok(d.politica(), "política")?;
    exigir(p == POLITICA_DE_PRUEBA, || format!("la política del servicio nuevo es {:?} y se había fijado {:?}", p, POLITICA_DE_PRUEBA))?;
    exigir(p != Politica::PREDETERMINADA, || String::from("la política de la prueba es igual a la de fábrica: la prueba no distingue nada"))?;
    // Y se cumple: tres fallos desde un origen ya ponen la espera (con la de fábrica serían cinco).
    let origen = ok(m.anonima.abrir_conexion(), "ABRIR_CONEXION")?.con_origen("tras-reiniciar");
    for _ in 0..3 {
        niega(origen.entrar("beto", b"mala-clave-5"), ErrorUsuarios::Credenciales, "fallo con la política que sobrevivió")?;
    }
    espera_de(origen.entrar("beto", CLAVE_BETO), "la espera con la política que sobrevivió")?;
    ok(d.cambiar_usuario("beto", &CambiosUsuario { reiniciar_fallos: true, ..CambiosUsuario::default() }), "reiniciar los fallos de beto")?;
    m.dueno = Some(Sesion { u: d, e });
    m.ana = Some(Sesion { u, e: ana });
    Ok(dice("terminó el servicio y arrancó otro sobre la misma base", "cargó los usuarios y grupos; las contraseñas, los números, los derechos y la política siguen"))
}

fn estadisticas(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let d = m.dueno.as_ref().ok_or_else(|| Falla::texto("falta el dueño"))?;
    let e = ok(d.u.estadisticas(), "estadísticas")?;
    detalle.push(format!(
        "{} conexiones, {} sesiones abiertas, {} entradas, {} fallidas, {} esperas impuestas, {} orígenes anotados, {} contraseñas cambiadas, {} guardados, {} peticiones, {} revocaciones",
        e.conexiones, e.sesiones, e.entradas, e.entradas_fallidas, e.esperas_impuestas, e.origenes_anotados, e.contrasenas_cambiadas, e.guardados, e.peticiones, e.revocaciones
    ));
    exigir(e.entradas >= 2 && e.guardados >= 1 && e.peticiones >= 3, || String::from("los contadores no reflejan lo que se hizo"))?;
    exigir(e.revocaciones_fallidas == 0, || format!("el servicio no pudo revocar {} conexiones con archivos", e.revocaciones_fallidas))?;
    let c = oka(m.arch.estadisticas(), "estadísticas de archivos")?;
    detalle.push(format!(
        "archivos: {} peticiones, {} conexiones, {} revocadas, {} peticiones rechazadas por revocada, {} fallos de vaciado",
        c.peticiones, c.conexiones, c.conexiones_revocadas, c.rechazadas_por_revocada, c.fallos_de_vaciado
    ));
    exigir(c.conexiones_revocadas >= e.revocaciones, || {
        format!("archivos revocó {} conexiones y usuarios dice haber revocado {}", c.conexiones_revocadas, e.revocaciones)
    })?;
    exigir(c.fallos_de_vaciado == 0, || format!("archivos tuvo {} fallos de vaciado al guardar la base", c.fallos_de_vaciado))?;
    Ok(dice("leyó los contadores de usuarios y de archivos", format!("{} peticiones a usuarios", e.peticiones)))
}
