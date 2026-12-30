//! La configuración (`usuario/configuracion`): el formato y el esquema
//! directos, y el servicio `CONFIGURACION.ELF` sobre sus propios `archivos` y
//! `usuarios`, con un `ancla` de mentira en un hilo. Todo va a la raíz en
//! memoria: no se toca ningún aparato.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use ::configuracion::esquema;
use ::configuracion::formato::{Clase, Documento};
use ::configuracion::servicio::{DERECHO, RUTA_APROBADA};
use archivos::Cliente as ClienteArchivos;
use biblioteca as nv;
use comun::archivos::{Cambios as CambiosNodo, Credencial};
use entorno::ancla::{self, Ancla, proteccion};
use entorno::codec::{Escritor, Lector};
use entorno::configuracion::{CARPETA, CARPETA_GUIA, Cambios, Configuracion};
use entorno::llamar::{Fallo, R as Respuesta};
use entorno::servidor::{Atender, Contestacion, Servidor};
use entorno::sesion;
use nv::canal::ManijaRecibida;
use nv::hilo;
use nv::interfaz::{TipoRecurso, papel};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::{Duracion, Instante, plazo_en};
use nv::{Canal, Error, Inicio};
use usuarios::cliente::Cliente as ClienteUsuarios;
use usuarios::modelo::{NuevoUsuario, Sujeto};

use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

fn ok<T, E: core::fmt::Display>(r: Result<T, E>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

/// Exige que el servicio rechace con ese error.
fn niega<T>(r: Respuesta<T>, esperado: Error, que: &str) -> Result<(), Falla> {
    match r {
        Err(Fallo { error, .. }) if error == esperado => Ok(()),
        Err(f) => Err(Falla::texto(format!("{}: se esperaba «{}» y llegó «{}»", que, esperado.nombre(), f))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba «{}» y salió bien", que, esperado.nombre()))),
    }
}

/// El `ancla` de mentira: dice abierto lo que diga la bandera.
struct AnclaFalsa(Arc<AtomicBool>);

impl Atender for AnclaFalsa {
    fn peticion(&mut self, _s: &mut Servidor, _c: u64, operacion: u32, cuerpo: &mut Lector<'_>, _m: Vec<ManijaRecibida>) -> Respuesta<Contestacion> {
        if operacion != ancla::orden::VERIFICAR {
            return Err(Fallo::nuevo(Error::NoSoportado, "el ancla de la prueba solo verifica"));
        }
        let pide = cuerpo.u32()?;
        let mut e = Escritor::default();
        e.u32(if self.0.load(Ordering::Acquire) { pide & proteccion::TODAS } else { 0 });
        Ok(e.into())
    }
}

struct Mundo {
    archivos: Lanzado,
    usuarios: Lanzado,
    configuracion: Lanzado,
    arch: ClienteArchivos,
    anonima: ClienteUsuarios,
    dueno: ClienteUsuarios,
    conf: Configuracion,
    avisos: Cambios,
    ancla: Ancla,
    abierta: Arc<AtomicBool>,
    hilo_ancla: hilo::HiloUnido,
}

fn canal(c: Canal, nombre: &str) -> Entrega {
    Entrega { manija: c.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(nombre) }
}

fn programa(ctx: &Ctx, inicio: &Inicio, archivo: &str, nombre: &str, entregas: Vec<Entrega>) -> Result<Lanzado, Falla> {
    let p = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre == archivo)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", archivo), Error::NoEncontrado))?;
    let largo = p.memoria.tamano().en("MemoriaTamano")?;
    let a = Archivo { nombre: archivo, memoria: &p.memoria, desplazamiento: 0, largo };
    lanzar(ctx.grupo()?, nombre, &a, &[], entregas).map_err(|f| Falla::con_error(format!("lanzar {}: {}: {}", archivo, f.paso, f.detalle), f.error))
}

fn lanzar_todo(ctx: &Ctx, inicio: &Inicio, salida: &mut Option<Mundo>) -> R {
    let t = Instante::ahora();
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let energia = ctx.raiz()?.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
    let grupo = ctx.grupo()?.duplicar_igual().en("ManijaDuplicar(grupo)")?;
    let archivos = programa(ctx, inicio, "archivos.elf", "archivos", vec![
        canal(suyo, archivos::NOMBRE_CANAL),
        Entrega { manija: energia.en_manija(), papel: papel::RECURSO, indice: TipoRecurso::Energia as u32, nombre: String::from(nv::energia::NOMBRE_ENTREGA) },
        Entrega { manija: grupo, papel: papel::GRUPO_RAIZ, indice: 0, nombre: String::new() },
    ])?;
    let arch = ClienteArchivos::nuevo(nuestro);
    let del_dueno = || ok(arch.crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0), "conexión del dueño con archivos");

    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let usuarios = programa(ctx, inicio, "usuarios.elf", "usuarios", vec![
        canal(suyo, usuarios::NOMBRE_CANAL),
        canal(del_dueno()?.en_canal(), usuarios::NOMBRE_ARCHIVOS),
    ])?;
    let anonima = ClienteUsuarios::nuevo(nuestro);
    let entrar = || -> Result<ClienteUsuarios, Falla> {
        let u = ok(anonima.abrir_conexion(), "conexión con usuarios")?;
        ok(u.entrar("dueno", b""), "entrar como el dueño")?;
        Ok(u)
    };
    let (dueno, sesion_del_servicio) = (entrar()?, entrar()?);

    let abierta = Arc::new(AtomicBool::new(false));
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let bandera = abierta.clone();
    let hilo_ancla = hilo::lanzar("ancla-de-prueba", move || match Servidor::nuevo("ancla-de-prueba") {
        Ok(mut s) => s.atender(suyo, &mut AnclaFalsa(bandera)),
        Err(e) => -(e as i64),
    })
    .en("HiloCrear")?;
    let ancla = Ancla::nueva(nuestro);

    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let configuracion = programa(ctx, inicio, "configuracion.elf", "configuracion", vec![
        canal(suyo, entorno::configuracion::NOMBRE_CANAL),
        canal(del_dueno()?.en_canal(), sesion::ARCHIVOS),
        canal(sesion_del_servicio.en_canal(), sesion::USUARIOS),
        canal(ok(ancla.0.conectar_canal(), "conexión con el ancla de prueba")?, sesion::ANCLA),
    ])?;
    let conf = Configuracion::nueva(nuestro);
    let avisos = ok(conf.suscribir(), "suscribir")?;
    *salida = Some(Mundo { archivos, usuarios, configuracion, arch, anonima, dueno, conf, avisos, ancla, abierta, hilo_ancla });
    Ok(dice("cargó archivos, usuarios y configuracion, con un ancla de prueba en un hilo", t.transcurrido()))
}

fn leer_archivo(m: &Mundo, ruta: &str) -> Result<String, Falla> {
    let b = ok(m.arch.leer_todo(ruta), ruta)?;
    String::from_utf8(b).map_err(|_| Falla::texto(format!("«{}» no es texto UTF-8", ruta)))
}

fn de_maquina(archivo: &str) -> String {
    format!("{}/{}", CARPETA, archivo)
}

/// Edita un archivo de la máquina por fuera, como lo haría un editor.
fn editar(m: &Mundo, archivo: &str, cambios: &[(&str, &str)]) -> Result<(), Falla> {
    let ruta = de_maquina(archivo);
    let mut texto = leer_archivo(m, &ruta)?;
    for (viejo, nuevo) in cambios {
        exigir(texto.contains(viejo), || format!("«{}» no trae «{}»", archivo, viejo))?;
        texto = texto.replacen(viejo, nuevo, 1);
    }
    ok(m.arch.escribir_archivo(&ruta, texto.as_bytes(), 0o664), "escribir el archivo")
}

fn vale(m: &Mundo, clave: &str, esperado: &str) -> Result<(), Falla> {
    let v = ok(m.conf.leer(clave), clave)?;
    exigir(v == esperado, || format!("«{}» vale «{}» y se esperaba «{}»", clave, v, esperado))
}

/// Espera el aviso que traiga `clave`.
fn aviso(m: &Mundo, clave: &str) -> Result<Vec<String>, Falla> {
    let plazo = plazo_en(Duracion::desde_s(8));
    loop {
        let claves = m.avisos.esperar(plazo).en("esperar el aviso de cambios")?;
        if claves.iter().any(|c| c == clave) {
            return Ok(claves);
        }
    }
}

fn formato(detalle: &mut Vec<String>) -> R {
    let original = "# mío\n\n[escritorio]\n  separacion =  8   # entre ventanas\nfondo_color_1 = #1b1f3b # azul\n# fin\n\n[colores]\nfondo=#000000\n";
    let mut d = Documento::leer(original);
    exigir(d.texto() == original, || String::from("leer y volver a escribir cambió el texto"))?;
    d.fijar("escritorio", "separacion", "20");
    d.fijar("escritorio", "fondo_color_1", "#ffffff");
    d.fijar("escritorio", "margen", "3");
    d.fijar("sonido", "volumen", "10");
    let esperado = "# mío\n\n[escritorio]\n  separacion =  20   # entre ventanas\nfondo_color_1 = #ffffff # azul\nmargen = 3\n# fin\n\n[colores]\nfondo=#000000\n\n[sonido]\nvolumen = 10\n";
    exigir(d.texto() == esperado, || format!("editar dio:\n{}", d.texto()))?;
    exigir(d.quitar("escritorio", "margen") && d.quitar("sonido", "volumen") && d.texto().contains("# fin"), || String::from("quitar se llevó de más o de menos"))?;
    let a_medias = Documento::leer("[sonido]\nvolumen = 5\nsilen");
    let malas: Vec<usize> = a_medias.lineas().iter().filter(|(_, c)| matches!(c, Clase::Mala(_))).map(|l| l.0).collect();
    exigir(malas == [3], || format!("un archivo a medio escribir dio las líneas malas {:?}", malas))?;
    detalle.push(String::from("cambió, agregó y quitó claves sin tocar comentarios, espacios ni orden; dio la línea 3 de un archivo cortado"));
    Ok(dice("leyó y editó el formato", "bien"))
}

fn esquema_completo(detalle: &mut Vec<String>) -> R {
    let guia = esquema::guia("").ok_or_else(|| Falla::texto("no hay guía"))?;
    let mut claves = 0;
    let mut de_maquina = 0;
    for (tema, seccion) in esquema::secciones() {
        for c in seccion.todas() {
            let completa = format!("{}.{}", seccion.nombre, c.nombre);
            exigir(!c.explica.is_empty() && !c.corta.is_empty() && !c.ejemplos.is_empty(), || format!("«{}» sin explicación o sin ejemplo", completa))?;
            let (_, v) = ok(esquema::comprobar(&completa, c.fabrica), "valor de fábrica")?;
            exigir(v == c.fabrica, || format!("«{}»: la fábrica «{}» no está en su forma canónica «{}»", completa, c.fabrica, v))?;
            for e in c.ejemplos {
                let (n, v) = e.split_once('=').ok_or_else(|| Falla::texto(format!("«{}»: ejemplo sin «=»: {}", completa, e)))?;
                exigir(c.nombre == n.trim(), || format!("«{}»: el ejemplo es de otra clave: {}", completa, e))?;
                ok(esquema::comprobar(&completa, v), "ejemplo")?;
            }
            claves += 1;
            de_maquina += usize::from(!tema.personal);
        }
        for c in seccion.claves {
            let completa = format!("{}.{}", seccion.nombre, c.nombre);
            exigir(guia.contains(&format!("\n{}", completa)), || format!("la guía no documenta «{}»", completa))?;
        }
    }
    for (k, v) in esquema::atajos_de_fabrica() {
        ok(esquema::comprobar(&format!("atajos.{}", k), &v), "atajo de fábrica")?;
    }
    for mala in [("escritorio.separacion", "mucha"), ("colores.fondo", "azul"), ("red.direccion", "300.1.1.1/24"), ("atajos.super+x", "explotar"), ("no.existe", "1")] {
        exigir(esquema::comprobar(mala.0, mala.1).is_err(), || format!("aceptó {} = {}", mala.0, mala.1))?;
    }
    let inicial = esquema::archivos_iniciales(&[("sonido.volumen", "33")]);
    let puestas: usize = inicial.iter().map(|a| Documento::leer(&a.1).lineas().iter().filter(|(_, c)| matches!(c, Clase::Clave { .. })).count()).sum();
    exigir(puestas == de_maquina && inicial.iter().any(|a| a.0 == "sonido.txt" && a.1.contains("\nvolumen = 33\n")), || {
        format!("los archivos iniciales traen {} claves de {}", puestas, de_maquina)
    })?;
    for (nombre, texto) in esquema::archivos_personales() {
        let d = Documento::leer(&texto);
        exigir(!d.lineas().iter().any(|(_, c)| matches!(c, Clase::Clave { .. } | Clase::Mala(_))), || {
            format!("«{}» de una persona no está todo comentado", nombre)
        })?;
    }
    detalle.push(format!("{} claves y {} atajos; guía de {} bytes", claves, esquema::atajos_de_fabrica().len(), guia.len()));
    Ok(dice("comprobó que cada clave tiene explicación, ejemplo y fábrica válidos y sale en la guía", "bien"))
}

fn arranque(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    vale(m, "escritorio.separacion", "8")?;
    for (nombre, texto) in esquema::archivos_iniciales(&[]) {
        exigir(leer_archivo(m, &de_maquina(nombre))? == texto, || format!("«{}» no es el inicial", nombre))?;
    }
    let todo = ok(m.conf.todo(), "TODO")?;
    exigir(todo.len() == esquema::fabrica().len(), || format!("TODO trae {} claves", todo.len()))?;
    let guia = ok(m.conf.guia(""), "GUIA")?;
    exigir(Some(&guia) == esquema::guia("").as_ref(), || String::from("la guía no llegó entera"))?;
    for (nombre, texto) in esquema::guias() {
        exigir(leer_archivo(m, &format!("{}/{}", CARPETA_GUIA, nombre))? == texto, || format!("la guía «{}» no es la escrita", nombre))?;
    }
    let problemas = ok(m.conf.problemas(), "PROBLEMAS")?;
    exigir(problemas.is_empty(), || format!("los archivos iniciales dan problemas: {:?}", problemas))?;
    detalle.push(format!("guía de {} bytes; la de «red.dns» ocupa {}", guia.len(), ok(m.conf.guia("red.dns"), "GUIA red.dns")?.len()));
    Ok(dice("el servicio creó los archivos y la guía", format!("{} claves", todo.len())))
}

fn por_fuera(m: &mut Mundo, _d: &mut Vec<String>) -> R {
    let t = Instante::ahora();
    editar(m, "sonido.txt", &[("\nvolumen = 70\n", "\nvolumen = 20\n")])?;
    let claves = aviso(m, "sonido.volumen")?;
    exigir(claves.len() == 1, || format!("avisó de {:?} y solo cambió una", claves))?;
    vale(m, "sonido.volumen", "20")?;
    let tarda = t.transcurrido();
    editar(m, "sonido.txt", &[("\nvolumen = 20\n", "\nvolumen = muchisimo\n"), ("\nsilencio = no\n", "\nsilencio = si\n")])?;
    aviso(m, "sonido.silencio")?;
    vale(m, "sonido.volumen", "20")?;
    let problemas = ok(m.conf.problemas(), "PROBLEMAS")?;
    exigir(problemas.iter().any(|p| p.contains("sonido.txt línea ") && p.contains("sonido.volumen")), || {
        format!("los problemas no dicen el archivo y la línea de la clave mala: {:?}", problemas)
    })?;
    Ok(dice("un cambio hecho por fuera llegó avisado; una clave mala conservó su último valor y dijo su archivo y línea", tarda))
}

fn fijar(m: &mut Mundo, _d: &mut Vec<String>) -> R {
    editar(m, "sonido.txt", &[("\n[sonido]\n", "\n[sonido]\n# nota de la prueba\n")])?;
    ok(m.conf.fijar("sonido.silencio", "no", None), "FIJAR silencio")?;
    let texto = leer_archivo(m, &de_maquina("sonido.txt"))?;
    exigir(texto.contains("# nota de la prueba") && texto.contains("\nsilencio = no\n") && texto.contains("muchisimo"), || {
        String::from("FIJAR no conservó el resto del archivo")
    })?;
    niega(m.conf.fijar("sonido.volumen", "101", None), Error::ArgumentoInvalido, "volumen fuera de rango")?;
    ok(m.conf.fijar("atajos.mayus+super+t", "abrir terminal", None), "FIJAR atajo")?;
    vale(m, "atajos.super+mayus+t", "abrir terminal")?;
    ok(m.conf.quitar("atajos.super+mayus+t", None), "QUITAR atajo")?;
    niega(m.conf.leer("atajos.super+mayus+t"), Error::NoEncontrado, "atajo quitado")?;
    ok(m.conf.quitar("sonido.volumen", None), "QUITAR volumen")?;
    vale(m, "sonido.volumen", "70")?;
    Ok(dice("FIJAR y QUITAR editaron solo su clave y rechazaron un valor fuera de rango", "bien"))
}

fn protegidas(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    editar(m, "ancla.txt", &[("\ndiscos = si\n", "\ndiscos = no\n")])?;
    let limite = Instante::ahora().mas(Duracion::desde_s(8));
    let pendiente = loop {
        if let Some(p) = ok(m.conf.problemas(), "PROBLEMAS")?.into_iter().find(|p| p.contains("ancla.discos") && p.contains("PENDIENTE")) {
            break p;
        }
        exigir(!limite.vencido(), || String::from("la edición de «ancla.discos» no quedó pendiente en 8 s"))?;
        hilo::dormir(Duracion::desde_ms(100));
    };
    detalle.push(pendiente);
    vale(m, "ancla.discos", "si")?;
    niega(m.conf.fijar("ancla.minutos", "30", None), Error::SinDerechos, "protegida sin super sudo")?;
    ok(m.conf.aplicar(Some(&m.ancla)), "APLICAR sin super sudo levantado")?;
    vale(m, "ancla.discos", "si")?;
    m.abierta.store(true, Ordering::Release);
    ok(m.conf.aplicar(Some(&m.ancla)), "APLICAR con super sudo")?;
    vale(m, "ancla.discos", "no")?;
    ok(m.conf.fijar("ancla.minutos", "30", Some(&m.ancla)), "FIJAR protegida con super sudo")?;
    vale(m, "ancla.minutos", "30")?;
    m.abierta.store(false, Ordering::Release);
    let aprobadas = leer_archivo(m, RUTA_APROBADA)?;
    exigir(aprobadas.contains("discos = no") && aprobadas.contains("minutos = 30"), || format!("lo aprobado no quedó guardado:\n{}", aprobadas))?;
    Ok(dice("una protegida editada a mano rigió lo anterior hasta aplicar con super sudo", "bien"))
}

fn identidad(m: &mut Mundo, _d: &mut Vec<String>) -> R {
    ok(m.dueno.alta_usuario(&NuevoUsuario { nombre: String::from("ana"), ..NuevoUsuario::default() }, false), "alta de ana")?;
    ok(m.dueno.fijar_contrasena("ana", b"clave-de-ana-1"), "contraseña de ana")?;
    let ana = ok(m.anonima.abrir_conexion(), "conexión con usuarios")?;
    ok(ana.entrar("ana", b"clave-de-ana-1"), "entrar como ana")?;
    let suya = ok(m.conf.conectar(), "conexión de ana")?;
    let testigo = ok(ana.testigo(), "testigo")?;
    ok(suya.identificar(testigo.canal()), "IDENTIFICAR")?;
    niega(suya.identificar(testigo.canal()), Error::EstadoIncorrecto, "identificarse dos veces")?;
    niega(suya.fijar("sonido.volumen", "50", None), Error::SinDerechos, "FIJAR sin derecho")?;
    let heredada = ok(suya.conectar(), "conexión heredada")?;
    niega(heredada.fijar("sonido.volumen", "50", None), Error::SinDerechos, "FIJAR por una conexión heredada")?;
    ok(m.dueno.dar_derecho(&Sujeto::Usuario(String::from("ana")), DERECHO), "dar el derecho")?;
    ok(heredada.fijar("sonido.volumen", "50", None), "FIJAR con el derecho")?;
    vale(m, "sonido.volumen", "50")?;
    Ok(dice("sin el derecho no pudo cambiar nada (ni por una conexión salida de la suya); con él sí", "bien"))
}

fn capa_personal(m: &mut Mundo, _d: &mut Vec<String>) -> R {
    let ana = ok(m.dueno.info_usuario("ana"), "datos de ana")?;
    for (ruta, dueno) in [("/personas", 0), ("/personas/ana", ana.uid)] {
        // Que ya estén no estorba.
        let _ = m.arch.crear_directorio(ruta, 0o755);
        let cambios = CambiosNodo { dueno: Some(dueno), ..CambiosNodo::NINGUNO };
        ok(m.arch.cambiar(ruta, &cambios, false), ruta)?;
    }
    let sesion = ok(m.anonima.abrir_conexion(), "conexión con usuarios")?;
    ok(sesion.entrar("ana", b"clave-de-ana-1"), "entrar como ana")?;
    let suya = ok(m.conf.conectar(), "conexión de ana")?;
    let testigo = ok(sesion.testigo(), "testigo")?;
    ok(suya.identificar(testigo.canal()), "IDENTIFICAR")?;
    ok(suya.fijar("colores.fondo", "#000000", None), "FIJAR lo suyo")?;
    let texto = leer_archivo(m, "/personas/ana/.config/nuvarok/colores.txt")?;
    exigir(texto.contains("\nfondo = #000000\n"), || format!("no quedó en su archivo:\n{}", texto))?;
    exigir(ok(suya.leer("colores.fondo"), "lo de ana")? == "#000000", || String::from("ana no ve lo suyo"))?;
    vale(m, "colores.fondo", "#1a1b26")?;
    Ok(dice("cada quien cambió lo suyo en su carpeta y los demás no lo vieron", "bien"))
}

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio) {
    informe.seccion("configuración (formato, esquema y servicio)");
    informe.probar_con("Formato: editar sin tocar lo demás y decir la línea de lo que no se entiende", formato);
    informe.probar_con("Esquema: cada clave explicada, con ejemplo y en la guía", esquema_completo);
    let mut mundo: Option<Mundo> = None;
    informe.probar("Lanzar archivos, usuarios y configuracion", || lanzar_todo(ctx, inicio, &mut mundo));
    let Some(mut m) = mundo else { return };
    informe.probar_con("Crea los archivos y la guía si faltan", |d| arranque(&mut m, d));
    informe.probar_con("Editar un archivo por fuera: aviso a los suscritos y clave mala", |d| por_fuera(&mut m, d));
    informe.probar_con("Cambiar y quitar desde una conexión", |d| fijar(&mut m, d));
    informe.probar_con("Claves protegidas: pendientes hasta el super sudo", |d| protegidas(&mut m, d));
    informe.probar_con("Quién puede cambiar: el dueño o el derecho «sistema.configurar»", |d| identidad(&mut m, d));
    informe.probar_con("La carpeta de cada persona", |d| capa_personal(&mut m, d));
    let Mundo { archivos, usuarios, configuracion, ancla, hilo_ancla, .. } = m;
    let _ = configuracion.proceso.terminar(0);
    let _ = usuarios.proceso.terminar(0);
    let _ = archivos.proceso.terminar(0);
    // Sin su primera conexión el ancla de prueba termina.
    drop(ancla);
    let _ = hilo_ancla.unir();
}
