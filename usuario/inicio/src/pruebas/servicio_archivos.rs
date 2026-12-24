//! El servicio `archivos` (`usuario/archivos`): árbol de nombres, montajes,
//! permisos, caché de páginas y de bloques, escritura diferida, mapeo de
//! archivos y energía.
//!
//! Lanza `archivos.elf` del paquete de arranque con `biblioteca::lanzar` (con
//! su canal, el recurso de energía y el grupo raíz) y lo ejercita solo por su
//! canal. Todos los volúmenes son **imágenes en memoria**: las FAT12, FAT16 y
//! FAT32 del paquete de arranque se copian a objetos de memoria propios y el
//! servicio las monta ahí; el resto es el sistema de archivos en memoria del
//! propio servicio. Nada toca el servicio `disco` ni ningún aparato de
//! almacenamiento.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use archivos::protocolo::{Configuracion, ErrorServicio, Estadisticas};
use archivos::{Cliente, OpcionesMontar};
use biblioteca as nv;
use comun::archivos::{Acceso, Cambios, Credencial, ErrorArchivos, Permisos, TipoNodo};
use nv::hilo;
use nv::interfaz::{TipoRecurso, mapeo, papel};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Inicio, Memoria};

use crate::apoyo::Mapeo;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

/// Nombre del programa en el paquete de arranque.
const PROGRAMA: &str = "archivos.elf";

/// Lo que queda vivo de la sección: el servicio corriendo.
struct Servicio {
    lanzado: Lanzado,
    cliente: Cliente,
}

type S<T> = Result<T, ErrorServicio>;

/// Pasa un error del servicio a una falla de la prueba, con todo su texto.
fn ok<T>(r: S<T>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

/// Exige que una operación falle con exactamente ese error de archivos.
fn niega<T>(r: S<T>, esperado: ErrorArchivos, que: &str) -> Result<(), Falla> {
    match r {
        Err(e) if e.es(esperado) => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba «{}» y llegó «{}»", que, esperado, e))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba «{}» y salió bien", que, esperado))),
    }
}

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

/// Copia un archivo del paquete de arranque a un objeto de memoria propio
/// (la imagen de un volumen que el servicio va a montar).
fn copiar_imagen(inicio: &Inicio, nombre: &str) -> Result<Memoria, Falla> {
    let origen = inicio
        .programa(nombre)
        .ok_or_else(|| Falla::con_error(format!("{} no vino en el paquete de arranque", nombre), nv::Error::NoEncontrado))?;
    let tamano = origen.tamano().en("MemoriaTamano")?;
    let copia = Memoria::crear(tamano).en("MemoriaCrear(imagen)")?;
    // Cada copia de una FAT lleva su propio número de serie, como una imagen
    // nueva: el servicio no monta dos veces el mismo volumen.
    let serie_en = if nombre.starts_with("fat32") { Some(67u64) } else if nombre.starts_with("fat") { Some(39u64) } else { None };
    let mut buf = vec![0u8; 1 << 20];
    let mut pos = 0u64;
    while pos < tamano {
        let n = (tamano - pos).min(buf.len() as u64) as usize;
        origen.leer(pos, &mut buf[..n]).en("MemoriaLeer(paquete)")?;
        copia.escribir(pos, &buf[..n]).en("MemoriaEscribir(imagen)")?;
        pos += n as u64;
    }
    if let Some(desplazamiento) = serie_en {
        let n = COPIAS.fetch_add(1, Ordering::Relaxed) + 0x5eed_0001;
        copia.escribir(desplazamiento, &n.to_le_bytes()).en("MemoriaEscribir(serie)")?;
    }
    Ok(copia)
}

/// Cuántas imágenes FAT se copiaron (para darles un número de serie distinto).
static COPIAS: AtomicU32 = AtomicU32::new(0);

/// Si la imagen contiene los bytes dados en algún lugar.
fn imagen_contiene(imagen: &Memoria, patron: &[u8]) -> Result<bool, Falla> {
    let tamano = imagen.tamano().en("MemoriaTamano")?;
    let mut buf = vec![0u8; (1 << 20) + patron.len()];
    let mut pos = 0u64;
    while pos < tamano {
        let n = (tamano - pos).min(buf.len() as u64) as usize;
        imagen.leer(pos, &mut buf[..n]).en("MemoriaLeer(imagen)")?;
        if buf[..n].windows(patron.len()).any(|v| v == patron) {
            return Ok(true);
        }
        pos += (1 << 20).min(n) as u64;
    }
    Ok(false)
}

fn patron(semilla: u8, largo: usize) -> Vec<u8> {
    (0..largo).map(|i| (i as u8).wrapping_mul(7).wrapping_add(semilla) ^ ((i >> 8) as u8)).collect()
}

fn lineas() -> Vec<u8> {
    let mut v = Vec::new();
    for i in 0..2000 {
        v.extend_from_slice(format!("linea {:05}\n", i).as_bytes());
    }
    v
}

/// Las entradas de un directorio sin `.` ni `..`.
fn sin_puntos(entradas: Vec<archivos::protocolo::EntradaDir>) -> Vec<archivos::protocolo::EntradaDir> {
    entradas.into_iter().filter(|e| e.nombre != b"." && e.nombre != b"..").collect()
}

fn nombres(entradas: &[archivos::protocolo::EntradaDir]) -> Vec<String> {
    entradas.iter().map(|e| e.nombre_texto()).collect()
}

fn usuario(id: u32) -> Credencial {
    Credencial::nueva(id, id)
}

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio) {
    informe.seccion("servicio de archivos (árbol de nombres, montajes, permisos y cachés)");
    let mut servicio: Option<Servicio> = None;
    informe.probar("Lanzar archivos (ProcesoCrear, ProcesoCargar, ProcesoDarManija, ProcesoIniciar)", || {
        lanzar_servicio(ctx, inicio, &mut servicio)
    });
    let Some(s) = servicio else { return };
    let c = &s.cliente;
    informe.probar_con("Conexión inicial: la del dueño de la máquina, con todos los permisos", |d| credencial_inicial(c, d));
    informe.probar_con("Energía: el servicio está suscrito a los eventos de energía", |d| energia(c, d));
    informe.probar_con("Raíz en memoria: archivos, directorios, rutas con . y .., enlaces y errores", |d| raiz_en_memoria(c, d));
    informe.probar_con("Enlaces simbólicos: relativos, absolutos, en medio de la ruta y ciclos", |d| simbolicos(c, d));
    informe.probar_con("Enlaces duros, renombrar y borrar un archivo abierto", |d| duros_y_abiertos(c, d));
    informe.probar_con("Montaje temporal: cruce de la raíz en los dos sentidos y límite de espacio", |d| temporal(c, d));
    informe.probar_con("Montajes enlazados (bind), solo lectura y apilados", |d| enlazados_y_apilados(c, d));
    informe.probar_con("Desmontar ocupado (error claro) y desmontar diferido", |d| desmontar_ocupado(c, d));
    informe.probar_con("FAT12, FAT16 y FAT32 del paquete de arranque en discos en memoria", |d| fat_imagenes(c, inicio, d));
    probar_limpio(informe, c, "Formatos sin dueños ni permisos: los toman de las opciones del montaje", |d| fat_propiedad(c, inicio, d));
    probar_limpio(informe, c, "Cambios en FAT: crear, escribir, renombrar y persistir tras desmontar", |d| fat_cambios(c, inicio, d));
    informe.probar_con("Permisos de varias credenciales: lo que debe negarse se niega", |d| permisos(c, d));
    informe.probar_con("Conexiones: quién puede crear una con otra credencial", |d| conexiones(c, d));
    informe.probar_con("Revocar conexiones: quién puede, descendientes, abiertos y mapeos cerrados", |d| revocar(c, d));
    informe.probar_con("Espacios de nombres independientes (nuevo y copia)", |d| espacios(c, d));
    probar_limpio(informe, c, "Caché de páginas y de bloques: la lectura repetida no va al aparato", |d| cache(c, inicio, d));
    probar_limpio(informe, c, "Lectura anticipada y límite de la caché de páginas", |d| anticipada_y_limite(c, inicio, d));
    probar_limpio(informe, c, "Escritura diferida: llega al aparato pasado el plazo, con vaciar y al desmontar", |d| diferida(c, inicio, d));
    informe.probar_con("Datos grandes por memoria compartida", |d| memoria_compartida(c, d));
    informe.probar_con("Mapear un archivo en memoria con las páginas de la caché", |d| mapear(c, d));
    probar_limpio(informe, c, "ext4 por el servicio: montar EXT4.IMG, recorrer, escribir, desmontar y volver a montar", |d| formato_ext4(c, inicio, d));
    probar_limpio(informe, c, "ext4 por el servicio: la reserva de bloques según la credencial de quien escribe", |d| reserva_ext4(c, inicio, d));
    probar_limpio(informe, c, "Btrfs por el servicio: montar una imagen de BTRFS.IMG, recorrer, escribir y volver a montar", |d| formato_btrfs(c, inicio, d));
    probar_limpio(informe, c, "NTFS por el servicio: montar NTFS.IMG, recorrer, escribir y volver a montar", |d| formato_ntfs(c, inicio, d));
    probar_limpio(informe, c, "El mismo volumen montado dos veces se rechaza (salvo enlazado)", |d| doble_montaje(c, inicio, d));
    probar_limpio(informe, c, "Motivos completos: solo lectura por el formato y rechazos de montaje", |d| motivos_de_montaje(c, inicio, d));
    probar_limpio(informe, c, "FAT: renombrar sobre un destino existente (atómico)", |d| fat_reemplazo(c, inicio, d));
    informe.probar_con("Estadísticas y montajes al final", |d| final_(c, d));
    // El servicio se termina al acabar la sección: ninguna otra pieza lo usa.
    let _ = s.lanzado.proceso.terminar(0);
}

/// Como `probar_con`, para una prueba que monta volúmenes y los desmonta al
/// terminar: si falla a medias, los montajes que dejó se quitan, porque un
/// volumen que quedó montado hace que las pruebas siguientes que montan una
/// imagen con el mismo identificador se rechacen con «ocupado» y el fallo
/// original se vea como una cadena de fallos ajenos.
fn probar_limpio(informe: &mut Informe, c: &Cliente, nombre: &str, prueba: impl FnOnce(&mut Vec<String>) -> R) {
    let antes: Vec<u32> = c.montajes().map(|m| m.iter().map(|x| x.id).collect()).unwrap_or_default();
    informe.probar_con(nombre, |d| {
        let resultado = prueba(&mut *d);
        if resultado.is_err() {
            if let Ok(ahora) = c.montajes() {
                let mut nuevos: Vec<u32> = ahora.iter().map(|m| m.id).filter(|i| !antes.contains(i)).collect();
                nuevos.sort_unstable();
                nuevos.reverse();
                for id in &nuevos {
                    if c.desmontar_id(*id, false).is_err() {
                        let _ = c.desmontar_id(*id, true);
                    }
                }
                if !nuevos.is_empty() {
                    d.push(format!("tras el fallo se desmontaron los montajes que la prueba dejó: {:?}", nuevos));
                }
            }
        }
        resultado
    });
}

fn lanzar_servicio(ctx: &Ctx, inicio: &Inicio, salida: &mut Option<Servicio>) -> R {
    let programa = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre == PROGRAMA)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", PROGRAMA), nv::Error::NoEncontrado))?;
    let largo = programa.memoria.tamano().en("MemoriaTamano")?;
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let energia = ctx.raiz()?.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
    let grupo = ctx.grupo()?.duplicar_igual().en("ManijaDuplicar(grupo)")?;
    let entregas = vec![
        Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(archivos::NOMBRE_CANAL) },
        Entrega {
            manija: energia.en_manija(),
            papel: papel::RECURSO,
            indice: TipoRecurso::Energia as u32,
            nombre: String::from(nv::energia::NOMBRE_ENTREGA),
        },
        Entrega { manija: grupo, papel: papel::GRUPO_RAIZ, indice: 0, nombre: String::new() },
    ];
    let inicio_t = Instante::ahora();
    let archivo = Archivo { nombre: PROGRAMA, memoria: &programa.memoria, desplazamiento: 0, largo };
    let lanzado = lanzar(ctx.grupo()?, "archivos", &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    let tardo = inicio_t.transcurrido();
    let proceso = lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
    *salida = Some(Servicio { lanzado, cliente: Cliente::nuevo(nuestro) });
    Ok(dice(
        "cargó archivos con su canal, el recurso de energía y el grupo raíz, y lo arrancó",
        format!("proceso {} en {}; {} KiB de ELF", proceso, tardo, largo / 1024),
    ))
}

fn credencial_inicial(c: &Cliente, detalle: &mut Vec<String>) -> R {
    let (cred, delegar) = ok(c.credencial(), "CREDENCIAL")?;
    detalle.push(format!("usuario {}, grupo {}, todos los permisos {}, delegar {}", cred.usuario, cred.grupo, cred.todos_los_permisos, delegar));
    exigir(cred.todos_los_permisos && !delegar, || String::from("la conexión inicial no es la del dueño de la máquina"))?;
    let m = ok(c.montajes(), "MONTAJES")?;
    exigir(m.len() == 1 && m[0].formato == "memoria", || format!("se esperaba solo la raíz en memoria y hay {:?}", m))?;
    Ok(dice("pidió la credencial y los montajes", "dueño de la máquina; un montaje: la raíz en memoria"))
}

fn energia(c: &Cliente, detalle: &mut Vec<String>) -> R {
    let e = ok(c.energia(), "ENERGIA")?;
    detalle.push(format!("suscrito {}, suspensiones {}, reanudaciones {}", e.suscrito, e.suspensiones, e.reanudaciones));
    exigir(e.suscrito == 1, || {
        String::from("el servicio no está suscrito a los eventos de energía: no llevaría todo al medio antes de dormir")
    })?;
    Ok(dice("pidió el informe de energía (ENERGIA)", "suscrito"))
}

fn raiz_en_memoria(c: &Cliente, detalle: &mut Vec<String>) -> R {
    ok(c.crear_directorio("/a", 0o755), "mkdir /a")?;
    ok(c.crear_directorio("/a/b", 0o755), "mkdir /a/b")?;
    ok(c.escribir_archivo("/a/b/f.txt", b"hola mundo", 0o644), "crear /a/b/f.txt")?;
    for ruta in ["/a/b/f.txt", "/a/./b/../b/f.txt", "/a/b/../../a/b/f.txt", "//a///b//f.txt", "/../../a/b/f.txt"] {
        let leido = ok(c.leer_todo(ruta), ruta)?;
        exigir(leido == b"hola mundo", || format!("{}: leyó {:?}", ruta, String::from_utf8_lossy(&leido)))?;
    }
    let a = ok(c.atributos("/a/b/f.txt"), "atributos")?;
    exigir(a.tipo == TipoNodo::Archivo && a.tamano == 10 && a.permisos == Permisos(0o644) && a.dueno == 0, || {
        format!("atributos inesperados: {:?}", a)
    })?;
    let raiz = ok(c.atributos("/"), "atributos /")?;
    let sobre = ok(c.atributos("/a/.."), "atributos /a/..")?;
    let sobre_raiz = ok(c.atributos("/.."), "atributos /..")?;
    exigir(raiz.nodo == sobre.nodo && sobre_raiz.nodo == raiz.nodo, || {
        String::from("«..» de la raíz no es la raíz")
    })?;
    // Relativo a un directorio abierto.
    let d = ok(c.abrir_directorio("/a"), "abrir /a")?;
    let r = ok(d.abrir("b/f.txt", archivos::protocolo::abrir::LEER, 0), "abrir relativo")?;
    exigir(ok(r.leer_todo(), "leer relativo")? == b"hola mundo", || String::from("la ruta relativa leyó otra cosa"))?;
    let nombres_a = nombres(&ok(d.entradas(), "entradas")?);
    detalle.push(format!("/a tiene {:?}", nombres_a));
    exigir(nombres_a.iter().any(|n| n == "b") && nombres_a.iter().any(|n| n == ".") && nombres_a.iter().any(|n| n == ".."), || {
        format!("el directorio /a no lista b, . y ..: {:?}", nombres_a)
    })?;
    drop(r);
    drop(d);
    niega(c.abrir_lectura("/noexiste"), ErrorArchivos::NoExiste, "abrir /noexiste")?;
    niega(c.abrir_lectura("/a/b/f.txt/x"), ErrorArchivos::NoEsDirectorio, "abrir /a/b/f.txt/x")?;
    niega(c.abrir_lectura("/a/b/f.txt/"), ErrorArchivos::NoEsDirectorio, "abrir /a/b/f.txt/")?;
    niega(c.crear_directorio("/a", 0o755), ErrorArchivos::YaExiste, "mkdir /a")?;
    niega(c.quitar_directorio("/a"), ErrorArchivos::DirectorioNoVacio, "rmdir /a")?;
    niega(c.borrar("/a"), ErrorArchivos::EsDirectorio, "borrar /a")?;
    niega(c.quitar_directorio("/a/b/f.txt"), ErrorArchivos::NoEsDirectorio, "rmdir de un archivo")?;
    niega(c.crear_nuevo("/a/b/f.txt", 0o644).map(|_| ()), ErrorArchivos::YaExiste, "crear exclusivo sobre uno que existe")?;
    niega(c.renombrar("/a", "/a/b/x"), ErrorArchivos::ArgumentoInvalido, "mover un directorio dentro de sí mismo")?;
    niega(c.abrir_escritura("/a"), ErrorArchivos::EsDirectorio, "abrir un directorio para escribir")?;
    let largo = "n".repeat(2000);
    niega(c.crear_directorio(&format!("/{}", largo), 0o755), ErrorArchivos::NombreLargo, "nombre más largo que el máximo")?;
    Ok(dice(
        "creó, leyó y comparó un archivo por cinco rutas equivalentes, y probó los errores de nombres",
        "bien; «..» de la raíz es la raíz",
    ))
}

fn simbolicos(c: &Cliente, detalle: &mut Vec<String>) -> R {
    ok(c.crear_simbolico("/a/rel", "b/f.txt"), "ln -s relativo")?;
    ok(c.crear_simbolico("/abs", "/a/b"), "ln -s absoluto")?;
    ok(c.crear_simbolico("/a/sube", "../a/b"), "ln -s con ..")?;
    exigir(ok(c.leer_todo("/a/rel"), "leer /a/rel")? == b"hola mundo", || String::from("el enlace relativo no llegó al archivo"))?;
    exigir(ok(c.leer_todo("/abs/f.txt"), "leer /abs/f.txt")? == b"hola mundo", || String::from("el enlace absoluto en medio de la ruta falló"))?;
    exigir(ok(c.leer_todo("/a/sube/f.txt"), "leer /a/sube/f.txt")? == b"hola mundo", || String::from("el enlace con .. falló"))?;
    let l = ok(c.atributos_sin_seguir("/a/rel"), "lstat")?;
    exigir(l.tipo == TipoNodo::EnlaceSimbolico && l.tamano == 7, || format!("lstat de un enlace: {:?}", l))?;
    exigir(ok(c.atributos("/a/rel"), "stat")?.tipo == TipoNodo::Archivo, || String::from("stat no siguió el enlace"))?;
    exigir(ok(c.leer_enlace("/a/rel"), "readlink")? == b"b/f.txt", || String::from("readlink devolvió otro destino"))?;
    // Un enlace colgante: abrirlo falla; sin seguirlo, se ve.
    ok(c.crear_simbolico("/colgante", "/no/existe"), "ln -s colgante")?;
    niega(c.abrir_lectura("/colgante"), ErrorArchivos::NoExiste, "abrir un enlace colgante")?;
    ok(c.atributos_sin_seguir("/colgante"), "lstat de un colgante")?;
    // Ciclos: terminan con un error y no cuelgan.
    ok(c.crear_simbolico("/ciclo1", "/ciclo2"), "ln -s ciclo1")?;
    ok(c.crear_simbolico("/ciclo2", "/ciclo1"), "ln -s ciclo2")?;
    niega(c.abrir_lectura("/ciclo1"), ErrorArchivos::DemasiadosSimbolicos, "abrir un ciclo")?;
    ok(c.crear_simbolico("/propio", "/propio"), "ln -s a sí mismo")?;
    niega(c.atributos("/propio/x"), ErrorArchivos::DemasiadosSimbolicos, "atravesar un enlace a sí mismo")?;
    // Una ruta con 39 enlaces seguidos llega; con 41, no.
    ok(c.crear_simbolico("/cad0", "/a/b/f.txt"), "cadena 0")?;
    for i in 1..45u32 {
        ok(c.crear_simbolico(&format!("/cad{}", i), &format!("/cad{}", i - 1)), "cadena")?;
    }
    ok(c.leer_todo("/cad38"), "39 enlaces seguidos")?;
    niega(c.leer_todo("/cad44"), ErrorArchivos::DemasiadosSimbolicos, "45 enlaces seguidos")?;
    detalle.push(String::from("límite: 40 enlaces simbólicos seguidos"));
    // Barra final: sigue el enlace del último componente y exige directorio.
    exigir(ok(c.atributos("/abs/"), "stat /abs/")?.tipo == TipoNodo::Directorio, || String::from("«/abs/» no siguió el enlace"))?;
    niega(c.atributos("/a/rel/"), ErrorArchivos::NoEsDirectorio, "barra final tras un enlace a un archivo")?;
    Ok(dice("creó enlaces de todas las formas y los siguió", "bien; los ciclos y las cadenas largas terminan con DemasiadosSimbolicos"))
}

fn duros_y_abiertos(c: &Cliente, detalle: &mut Vec<String>) -> R {
    ok(c.enlazar("/a/b/f.txt", "/a/b/g.txt"), "ln")?;
    let a = ok(c.atributos("/a/b/f.txt"), "atributos")?;
    exigir(a.enlaces == 2, || format!("tiene {} enlaces y se esperaban 2", a.enlaces))?;
    {
        let g = ok(c.abrir("/a/b/g.txt", archivos::protocolo::abrir::LEER | archivos::protocolo::abrir::ESCRIBIR, 0), "abrir g")?;
        ok(g.escribir_en(0, b"HOLA"), "escribir por el otro nombre")?;
    }
    exigir(ok(c.leer_todo("/a/b/f.txt"), "leer f")? == b"HOLA mundo", || String::from("lo escrito por un nombre no se ve por el otro"))?;
    ok(c.renombrar("/a/b/g.txt", "/a/h.txt"), "renombrar")?;
    niega(c.abrir_lectura("/a/b/g.txt"), ErrorArchivos::NoExiste, "el nombre viejo ya no existe")?;
    exigir(ok(c.leer_todo("/a/h.txt"), "leer h")? == b"HOLA mundo", || String::from("el renombrado cambió el contenido"))?;
    // Renombrar sobre un archivo que existe lo reemplaza.
    ok(c.escribir_archivo("/a/otro.txt", b"otro", 0o644), "crear otro")?;
    ok(c.renombrar("/a/otro.txt", "/a/h.txt"), "renombrar sobre otro")?;
    exigir(ok(c.leer_todo("/a/h.txt"), "leer h")? == b"otro", || String::from("renombrar no reemplazó el destino"))?;
    // Mover un directorio a otro padre arregla su «..».
    ok(c.crear_directorio("/mover", 0o755), "mkdir /mover")?;
    ok(c.crear_directorio("/mover/d", 0o755), "mkdir /mover/d")?;
    ok(c.renombrar("/mover/d", "/a/d"), "mover un directorio")?;
    exigir(ok(c.atributos("/a/d/.."), "atributos /a/d/..")?.nodo == ok(c.atributos("/a"), "atributos /a")?.nodo, || {
        String::from("«..» del directorio movido no apunta a su padre nuevo")
    })?;
    // Un archivo abierto sobrevive a que le quiten todos los nombres y se
    // libera al cerrarlo.
    let ab = ok(c.abrir("/a/b/f.txt", archivos::protocolo::abrir::LEER, 0), "abrir f")?;
    ok(c.borrar("/a/b/f.txt"), "borrar f (abierto)")?;
    niega(c.abrir_lectura("/a/b/f.txt"), ErrorArchivos::NoExiste, "abrir lo borrado")?;
    exigir(ok(ab.leer_todo(), "leer lo borrado pero abierto")? == b"HOLA mundo", || String::from("el archivo abierto perdió su contenido al borrarlo"))?;
    let a = ok(ab.atributos(), "atributos del abierto")?;
    detalle.push(format!("abierto y sin nombres: enlaces {}, tamaño {}", a.enlaces, a.tamano));
    exigir(a.enlaces == 0, || format!("enlaces {}", a.enlaces))?;
    drop(ab);
    ok(c.borrar("/a/h.txt"), "borrar h")?;
    Ok(dice(
        "enlazó, renombró, reemplazó, movió y borró un archivo abierto",
        "bien; lo abierto se conserva hasta el último cierre",
    ))
}

fn temporal(c: &Cliente, detalle: &mut Vec<String>) -> R {
    ok(c.crear_directorio("/tmp", 0o755), "mkdir /tmp")?;
    let opciones = OpcionesMontar { permisos_directorios: 0o1777, ..OpcionesMontar::default() };
    let id = ok(c.montar_temporal("/tmp", 64 * 1024, &opciones), "montar temporal")?;
    detalle.push(format!("montaje {}", id));
    ok(c.crear_directorio("/tmp/x", 0o755), "mkdir /tmp/x")?;
    ok(c.escribir_archivo("/tmp/x/dato", b"en el temporal", 0o644), "crear en /tmp")?;
    ok(c.escribir_archivo("/marca.txt", b"marca", 0o644), "crear /marca.txt")?;
    // Cruce del punto de montaje hacia dentro y hacia fuera.
    let raiz_tmp = ok(c.atributos("/tmp"), "atributos /tmp")?;
    exigir(raiz_tmp.permisos == Permisos(0o1777), || format!("la raíz del temporal tiene permisos {:o}", raiz_tmp.permisos.0))?;
    let afuera = ok(c.atributos("/tmp/.."), "atributos /tmp/..")?;
    exigir(afuera.nodo == ok(c.atributos("/"), "/")?.nodo, || String::from("«/tmp/..» no volvió a la raíz"))?;
    exigir(ok(c.leer_todo("/tmp/../marca.txt"), "leer /tmp/../marca.txt")? == b"marca", || String::from("salir del montaje y volver a entrar falló"))?;
    exigir(ok(c.leer_todo("/tmp/x/../../tmp/x/dato"), "leer con ..")? == b"en el temporal", || String::from("subir dos niveles desde el temporal falló"))?;
    // El límite de espacio se informa al llevar lo escrito al medio.
    let grande = patron(1, 100 * 1024);
    let a = ok(c.crear("/tmp/grande", 0o644), "crear /tmp/grande")?;
    ok(a.escribir(&grande), "escribir 100 KiB (queda en la caché de páginas)")?;
    niega(a.vaciar(), ErrorArchivos::SinEspacio, "vaciar un archivo que no cabe")?;
    ok(a.truncar(0), "truncar")?;
    drop(a);
    ok(c.borrar("/tmp/grande"), "borrar /tmp/grande")?;
    let info = ok(c.info_volumen("/tmp"), "info del temporal")?;
    exigir(info.formato == "memoria" && info.bloques_totales == 16, || format!("info: {:?}", info))?;
    Ok(dice(
        "montó un sistema temporal de 64 KiB, cruzó el punto de montaje en los dos sentidos y lo llenó",
        "bien; SinEspacio al vaciar lo que no cabe",
    ))
}

fn enlazados_y_apilados(c: &Cliente, detalle: &mut Vec<String>) -> R {
    ok(c.crear_directorio("/bind", 0o755), "mkdir /bind")?;
    ok(c.crear_directorio("/solo", 0o755), "mkdir /solo")?;
    let b = ok(c.montar_enlazado("/bind", "/tmp/x", false), "montar enlazado")?;
    let s = ok(c.montar_enlazado("/solo", "/tmp/x", true), "montar enlazado de solo lectura")?;
    detalle.push(format!("montajes enlazados {} y {}", b, s));
    exigir(ok(c.leer_todo("/bind/dato"), "leer por el enlazado")? == b"en el temporal", || String::from("el montaje enlazado no ve lo del origen"))?;
    ok(c.escribir_archivo("/bind/nuevo", b"por el bind", 0o644), "crear por el enlazado")?;
    exigir(ok(c.leer_todo("/tmp/x/nuevo"), "leer por el origen")? == b"por el bind", || String::from("lo escrito por el enlazado no se ve en el origen"))?;
    niega(c.crear("/solo/otro", 0o644).map(|_| ()), ErrorArchivos::SoloLectura, "crear en un enlazado de solo lectura")?;
    niega(c.abrir_escritura("/solo/dato"), ErrorArchivos::SoloLectura, "abrir para escribir en solo lectura")?;
    exigir(ok(c.leer_todo("/solo/nuevo"), "leer solo lectura")? == b"por el bind", || String::from("el enlazado de solo lectura no deja leer"))?;
    // «..» desde la raíz de un enlazado sube al directorio donde está montado.
    exigir(
        ok(c.atributos("/bind/.."), "/bind/..")?.nodo == ok(c.atributos("/"), "/")?.nodo,
        || String::from("«/bind/..» no es la raíz"),
    )?;
    // El enlazado es de un directorio, no de un archivo.
    niega(c.montar_enlazado("/bind", "/marca.txt", false), ErrorArchivos::NoEsDirectorio, "enlazar un archivo")?;
    // Apilados: lo último montado cubre lo anterior.
    ok(c.crear_directorio("/pila", 0o755), "mkdir /pila")?;
    ok(c.escribir_archivo("/pila/debajo", b"abajo", 0o644), "crear /pila/debajo")?;
    let m1 = ok(c.montar_temporal("/pila", 0, &OpcionesMontar::default()), "montar temporal 1")?;
    ok(c.escribir_archivo("/pila/uno", b"1", 0o644), "crear /pila/uno")?;
    niega(c.abrir_lectura("/pila/debajo"), ErrorArchivos::NoExiste, "lo de abajo queda cubierto")?;
    let m2 = ok(c.montar_temporal("/pila", 0, &OpcionesMontar::default()), "montar temporal 2")?;
    ok(c.escribir_archivo("/pila/dos", b"2", 0o644), "crear /pila/dos")?;
    niega(c.abrir_lectura("/pila/uno"), ErrorArchivos::NoExiste, "el segundo cubre al primero")?;
    niega(c.desmontar_id(m1, false), ErrorArchivos::Ocupado, "desmontar el de abajo con otro encima")?;
    ok(c.desmontar("/pila", false), "desmontar el de arriba")?;
    exigir(ok(c.leer_todo("/pila/uno"), "leer /pila/uno")? == b"1", || String::from("al desmontar el de arriba no reapareció el de abajo"))?;
    ok(c.desmontar("/pila", false), "desmontar el de abajo")?;
    exigir(ok(c.leer_todo("/pila/debajo"), "leer /pila/debajo")? == b"abajo", || String::from("al desmontar todo no reapareció el directorio original"))?;
    detalle.push(format!("apilados {} y {}", m1, m2));
    ok(c.desmontar("/bind", false), "desmontar /bind")?;
    ok(c.desmontar("/solo", false), "desmontar /solo")?;
    exigir(sin_puntos(ok(c.directorio("/bind"), "directorio /bind")?).is_empty(), || String::from("tras desmontar, /bind no está vacío"))?;
    Ok(dice(
        "montó enlazados (uno de solo lectura) y apiló dos montajes sobre un directorio",
        "bien; el último cubre al anterior y al desmontarlo reaparece",
    ))
}

fn desmontar_ocupado(c: &Cliente, detalle: &mut Vec<String>) -> R {
    ok(c.crear_directorio("/oc", 0o755), "mkdir /oc")?;
    let id = ok(c.montar_temporal("/oc", 0, &OpcionesMontar::default()), "montar")?;
    ok(c.escribir_archivo("/oc/f", b"contenido", 0o644), "crear /oc/f")?;
    let abierto = ok(c.abrir_lectura("/oc/f"), "abrir /oc/f")?;
    let e = match c.desmontar("/oc", false) {
        Err(e) => e,
        Ok(()) => return Err(Falla::texto("desmontó un montaje con un archivo abierto")),
    };
    detalle.push(format!("el servicio dijo: {}", e));
    exigir(e.es(ErrorArchivos::Ocupado), || format!("se esperaba Ocupado y llegó {}", e))?;
    let lista = ok(c.montajes(), "montajes")?;
    let este = lista.iter().find(|m| m.id == id).ok_or_else(|| Falla::texto("el montaje no está en la lista"))?;
    exigir(este.abiertos == 1, || format!("el montaje dice {} abiertos", este.abiertos))?;
    // Montaje dentro del montaje: también lo ocupa.
    ok(c.crear_directorio("/oc/dentro", 0o755), "mkdir /oc/dentro")?;
    let hijo = ok(c.montar_temporal("/oc/dentro", 0, &OpcionesMontar::default()), "montar dentro")?;
    niega(c.desmontar_id(id, false), ErrorArchivos::Ocupado, "desmontar con otro montaje dentro")?;
    ok(c.desmontar_id(hijo, false), "desmontar el de dentro")?;
    // Diferido: se suelta del árbol y el archivo abierto sigue vivo.
    ok(c.desmontar("/oc", true), "desmontar diferido")?;
    niega(c.abrir_lectura("/oc/f"), ErrorArchivos::NoExiste, "tras el diferido el nombre ya no está")?;
    exigir(ok(abierto.leer_todo(), "leer lo abierto")? == b"contenido", || String::from("el abierto dejó de leerse tras desmontar diferido"))?;
    let lista = ok(c.montajes(), "montajes")?;
    exigir(lista.iter().any(|m| m.id == id && m.banderas & archivos::protocolo::bandera_montaje::DESMONTANDO != 0), || {
        String::from("el montaje soltado no figura como «desmontando»")
    })?;
    drop(abierto);
    let lista = ok(c.montajes(), "montajes")?;
    exigir(!lista.iter().any(|m| m.id == id), || String::from("al cerrar lo último, el montaje no terminó de desmontarse"))?;
    niega(c.desmontar("/", false), ErrorArchivos::ArgumentoInvalido, "desmontar la raíz")?;
    Ok(dice(
        "desmontó con algo abierto y con algo montado dentro, y desmontó diferido",
        "bien; Ocupado con texto claro, y el diferido termina al cerrar lo último",
    ))
}

const IMAGENES: [(&str, &str, &str); 3] = [("fat12.img", "fat12", "/f12"), ("fat16.img", "fat16", "/f16"), ("fat32.img", "fat32", "/f32")];

fn fat_imagenes(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let mut resumen = Vec::new();
    for (archivo, formato, punto) in IMAGENES {
        let imagen = copiar_imagen(inicio, archivo)?;
        ok(c.crear_directorio(punto, 0o755), "mkdir del punto")?;
        let id = ok(c.montar_memoria(punto, &imagen, "", &OpcionesMontar::default()), &format!("montar {}", archivo))?;
        let info = ok(c.info_volumen(punto), "info del volumen")?;
        detalle.push(format!(
            "{} montado ({}): {} bloques de {} bytes, {} libres, nombre máximo {}",
            archivo, id, info.bloques_totales, info.tamano_bloque, info.bloques_libres, info.nombre_maximo
        ));
        exigir(info.formato == formato, || format!("{}: el formato dice «{}» y se esperaba «{}»", archivo, info.formato, formato))?;
        let leeme = ok(c.leer_todo(&format!("{}/LEEME.TXT", punto)), "leer LEEME.TXT")?;
        exigir(leeme == b"Nuvarok: volumen FAT de prueba.\n", || format!("{}: LEEME.TXT dice {:?}", archivo, String::from_utf8_lossy(&leeme)))?;
        let raiz = nombres(&ok(c.directorio(punto), "directorio")?);
        exigir(raiz.iter().any(|n| n.eq_ignore_ascii_case("LEEME.TXT")) && raiz.iter().any(|n| n == "Documentos con nombre largo"), || {
            format!("{}: la raíz lista {:?}", archivo, raiz)
        })?;
        let ruta = format!("{}/Documentos con nombre largo/lineas.txt", punto);
        let lineas_leidas = ok(c.leer_todo(&ruta), "leer lineas.txt")?;
        exigir(lineas_leidas == lineas(), || format!("{}: lineas.txt no coincide ({} bytes)", archivo, lineas_leidas.len()))?;
        let largo = ok(c.leer_todo(&format!("{}/Documentos con nombre largo/Archivo de prueba con un nombre bastante largo.txt", punto)), "leer el de nombre largo")?;
        exigir(largo == b"contenido del archivo de nombre largo\n", || format!("{}: el de nombre largo dice {:?}", archivo, String::from_utf8_lossy(&largo)))?;
        let vacio = ok(c.atributos(&format!("{}/VACIO.DAT", punto)), "atributos de VACIO.DAT")?;
        exigir(vacio.tamano == 0 && vacio.tipo == TipoNodo::Archivo, || format!("{}: VACIO.DAT: {:?}", archivo, vacio))?;
        // Atravesar el punto de montaje en los dos sentidos.
        exigir(ok(c.atributos(&format!("{}/..", punto)), "..")?.nodo == ok(c.atributos("/"), "/")?.nodo, || {
            format!("{}: «..» de la raíz del volumen no sube al punto de montaje", archivo)
        })?;
        niega(c.crear_simbolico(&format!("{}/enlace", punto), "LEEME.TXT"), ErrorArchivos::NoSoportado, "enlace simbólico en FAT")?;
        resumen.push(format!("{} ({} bloques)", formato, info.bloques_totales));
    }
    let montajes = ok(c.montajes(), "montajes")?;
    exigir(montajes.iter().filter(|m| m.formato.starts_with("fat")).count() == 3, || format!("montajes: {:?}", montajes))?;
    Ok(dice(
        "copió fat12.img, fat16.img y fat32.img a memoria propia, las montó (formato reconocido) y leyó sus archivos",
        resumen.join(", "),
    ))
}

fn fat_propiedad(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let imagen = copiar_imagen(inicio, "fat12.img")?;
    ok(c.crear_directorio("/prop", 0o755), "mkdir /prop")?;
    let opciones = OpcionesMontar {
        dueno: 1000,
        grupo: 1000,
        permisos_archivos: 0o640,
        permisos_directorios: 0o750,
        ..OpcionesMontar::default()
    };
    ok(c.montar_memoria("/prop", &imagen, "fat", &opciones), "montar con propiedad")?;
    let a = ok(c.atributos("/prop/LEEME.TXT"), "atributos")?;
    detalle.push(format!("LEEME.TXT: dueño {}, grupo {}, permisos {:o}", a.dueno, a.grupo, a.permisos.0));
    exigir(a.dueno == 1000 && a.grupo == 1000 && a.permisos == Permisos(0o640), || format!("atributos: {:?}", a))?;
    let d = ok(c.atributos("/prop"), "atributos de la raíz")?;
    exigir(d.permisos == Permisos(0o750) && d.dueno == 1000, || format!("raíz: {:?}", d))?;
    let dueno = ok(c.crear_conexion(&usuario(1000), 0), "conexión de 1000")?;
    let otro = ok(c.crear_conexion(&usuario(2000), 0), "conexión de 2000")?;
    exigir(ok(dueno.leer_todo("/prop/LEEME.TXT"), "leer como dueño")?.starts_with(b"Nuvarok"), || String::from("el dueño del montaje no puede leer"))?;
    niega(otro.leer_todo("/prop/LEEME.TXT"), ErrorArchivos::SinPermiso, "leer como otro usuario")?;
    niega(otro.atributos("/prop/LEEME.TXT"), ErrorArchivos::SinPermiso, "atravesar el directorio sin permiso de buscar")?;
    // Cambiar permisos en un formato sin ellos: el formato lo rechaza.
    niega(
        dueno.cambiar("/prop/LEEME.TXT", &Cambios { permisos: Some(Permisos(0o600)), ..Cambios::NINGUNO }, false),
        ErrorArchivos::NoSoportado,
        "chmod en FAT",
    )?;
    ok(c.desmontar("/prop", false), "desmontar /prop")?;
    Ok(dice("montó FAT12 con dueño 1000 y permisos 640/750", "bien; el dueño lee y otro usuario no"))
}

fn fat_cambios(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let imagen = copiar_imagen(inicio, "fat16.img")?;
    ok(c.crear_directorio("/cam", 0o755), "mkdir /cam")?;
    ok(c.montar_memoria("/cam", &imagen, "", &OpcionesMontar::default()), "montar")?;
    let datos = patron(9, 20_000);
    ok(c.crear_directorio("/cam/Nueva carpeta", 0o755), "mkdir")?;
    ok(c.escribir_archivo("/cam/Nueva carpeta/Datos de prueba largos.bin", &datos, 0o644), "crear con nombre largo")?;
    exigir(ok(c.leer_todo("/cam/Nueva carpeta/Datos de prueba largos.bin"), "leer")? == datos, || String::from("lo escrito no se lee igual"))?;
    ok(c.renombrar("/cam/Nueva carpeta/Datos de prueba largos.bin", "/cam/MOVIDO.BIN"), "renombrar entre directorios")?;
    ok(c.renombrar("/cam/VACIO.DAT", "/cam/Nueva carpeta/VACIO.DAT"), "mover un archivo")?;
    // En FAT no hay nodos abiertos que borrar: se rechaza con un error claro.
    let abierto = ok(c.abrir_lectura("/cam/MOVIDO.BIN"), "abrir")?;
    niega(c.borrar("/cam/MOVIDO.BIN"), ErrorArchivos::Ocupado, "borrar un archivo abierto en FAT")?;
    drop(abierto);
    niega(c.quitar_directorio("/cam/Nueva carpeta"), ErrorArchivos::DirectorioNoVacio, "rmdir con algo dentro")?;
    // Truncar y crecer con huecos.
    {
        let a = ok(c.abrir("/cam/MOVIDO.BIN", archivos::protocolo::abrir::LEER | archivos::protocolo::abrir::ESCRIBIR, 0), "abrir")?;
        ok(a.truncar(100), "truncar a 100")?;
        exigir(ok(a.atributos(), "atributos")?.tamano == 100, || String::from("truncar no cambió el tamaño visible"))?;
        ok(a.escribir_en(10_000, b"FIN"), "escribir lejos")?;
        let todo = ok(a.leer_todo(), "leer todo")?;
        exigir(todo.len() == 10_003 && todo[100..10_000].iter().all(|b| *b == 0) && &todo[10_000..] == b"FIN" && todo[..100] == datos[..100], || {
            format!("el archivo con hueco quedó mal ({} bytes)", todo.len())
        })?;
        ok(a.vaciar(), "vaciar")?;
    }
    // Desmontar lleva todo al medio: al montar la imagen otra vez está.
    ok(c.desmontar("/cam", false), "desmontar")?;
    exigir(c.atributos("/cam/MOVIDO.BIN").is_err(), || String::from("tras desmontar, /cam/MOVIDO.BIN sigue visible"))?;
    ok(c.montar_memoria("/cam", &imagen, "fat", &OpcionesMontar::solo_lectura()), "montar de nuevo, solo lectura")?;
    let a = ok(c.atributos("/cam/MOVIDO.BIN"), "atributos tras remontar")?;
    exigir(a.tamano == 10_003, || format!("tras remontar el tamaño es {}", a.tamano))?;
    let todo = ok(c.leer_todo("/cam/MOVIDO.BIN"), "leer tras remontar")?;
    exigir(&todo[10_000..] == b"FIN" && todo[..100] == datos[..100], || String::from("el contenido no sobrevivió al desmontar"))?;
    niega(c.crear("/cam/x", 0o644).map(|_| ()), ErrorArchivos::SoloLectura, "crear en un montaje de solo lectura")?;
    niega(c.borrar("/cam/MOVIDO.BIN"), ErrorArchivos::SoloLectura, "borrar en solo lectura")?;
    ok(c.desmontar("/cam", false), "desmontar")?;
    detalle.push(String::from("la imagen en memoria quedó con lo escrito"));
    Ok(dice("creó, renombró, truncó y escribió en FAT16, desmontó y volvió a montar la imagen", "bien; todo estaba en la imagen"))
}

fn permisos(c: &Cliente, detalle: &mut Vec<String>) -> R {
    ok(c.crear_directorio("/perm", 0o755), "mkdir /perm")?;
    ok(c.crear_directorio("/perm/privado", 0o700), "mkdir privado")?;
    ok(c.escribir_archivo("/perm/privado/secreto", b"secreto", 0o600), "crear secreto")?;
    ok(c.crear_directorio("/perm/publico", 0o1777), "mkdir publico (pegajoso)")?;
    ok(c.escribir_archivo("/perm/solo-dueno", b"x", 0o644), "crear solo-dueno")?;
    ok(c.escribir_archivo("/perm/ejecutable", b"#!", 0o755), "crear ejecutable")?;
    ok(c.escribir_archivo("/perm/sin-ejecutar", b"#!", 0o644), "crear sin-ejecutar")?;
    let u1 = ok(c.crear_conexion(&usuario(1000), 0), "conexión de 1000")?;
    let u2 = ok(c.crear_conexion(&usuario(2000), 0), "conexión de 2000")?;
    detalle.push(String::from("usuario 1000 y usuario 2000, sin permisos especiales"));
    // Buscar en cada directorio de la ruta.
    niega(u1.leer_todo("/perm/privado/secreto"), ErrorArchivos::SinPermiso, "atravesar un directorio sin permiso de buscar")?;
    niega(u1.directorio("/perm/privado"), ErrorArchivos::SinPermiso, "listar un directorio 700")?;
    ok(u1.leer_todo("/perm/solo-dueno"), "leer un archivo 644 como otro")?;
    // Escribir.
    niega(u1.abrir_escritura("/perm/solo-dueno"), ErrorArchivos::SinPermiso, "escribir un archivo 644 de otro")?;
    niega(u1.crear("/perm/nuevo", 0o644).map(|_| ()), ErrorArchivos::SinPermiso, "crear en un directorio 755 de otro")?;
    niega(u1.crear_directorio("/perm/d", 0o755), ErrorArchivos::SinPermiso, "mkdir en un directorio 755 de otro")?;
    niega(u1.borrar("/perm/solo-dueno"), ErrorArchivos::SinPermiso, "borrar en un directorio 755 de otro")?;
    niega(u1.renombrar("/perm/solo-dueno", "/perm/otro-nombre"), ErrorArchivos::SinPermiso, "renombrar en un directorio de otro")?;
    niega(u1.crear_simbolico("/perm/enl", "x"), ErrorArchivos::SinPermiso, "enlace simbólico en un directorio de otro")?;
    niega(u1.enlazar("/perm/solo-dueno", "/perm/enlace"), ErrorArchivos::SinPermiso, "enlace duro en un directorio de otro")?;
    // Directorio público con bit pegajoso.
    let f1 = ok(u1.crear("/perm/publico/de1", 0o644), "crear en /perm/publico como 1000")?;
    drop(f1);
    let a = ok(u1.atributos("/perm/publico/de1"), "atributos")?;
    exigir(a.dueno == 1000 && a.grupo == 1000, || format!("el archivo creado tiene dueño {} y grupo {}", a.dueno, a.grupo))?;
    niega(u2.borrar("/perm/publico/de1"), ErrorArchivos::NoPermitido, "borrar lo de otro en un directorio pegajoso")?;
    niega(u2.renombrar("/perm/publico/de1", "/perm/publico/robado"), ErrorArchivos::NoPermitido, "renombrar lo de otro en un directorio pegajoso")?;
    niega(u2.abrir_escritura("/perm/publico/de1"), ErrorArchivos::SinPermiso, "escribir lo de otro")?;
    ok(u1.borrar("/perm/publico/de1"), "el dueño borra lo suyo")?;
    // Cambiar permisos y dueño.
    niega(
        u1.cambiar("/perm/solo-dueno", &Cambios { permisos: Some(Permisos(0o777)), ..Cambios::NINGUNO }, false),
        ErrorArchivos::NoPermitido,
        "chmod de un archivo ajeno",
    )?;
    ok(c.escribir_archivo("/perm/publico/mio", b"m", 0o644), "crear mio como dueño")?;
    ok(c.cambiar("/perm/publico/mio", &Cambios { dueno: Some(1000), grupo: Some(1000), ..Cambios::NINGUNO }, false), "chown como dueño de la máquina")?;
    ok(u1.cambiar("/perm/publico/mio", &Cambios { permisos: Some(Permisos(0o600)), ..Cambios::NINGUNO }, false), "chmod del propio")?;
    niega(
        u1.cambiar("/perm/publico/mio", &Cambios { dueno: Some(2000), ..Cambios::NINGUNO }, false),
        ErrorArchivos::NoPermitido,
        "regalar un archivo",
    )?;
    niega(u2.leer_todo("/perm/publico/mio"), ErrorArchivos::SinPermiso, "leer un archivo 600 de otro")?;
    // Tocar un archivo: solo quien puede escribirlo, a la hora actual.
    ok(c.cambiar("/perm/solo-dueno", &Cambios { permisos: Some(Permisos(0o666)), ..Cambios::NINGUNO }, false), "chmod 666")?;
    let t = comun::archivos::Tiempo::nuevo(1_000_000, 0);
    ok(u1.cambiar("/perm/solo-dueno", &Cambios { modificacion: Some(t), ..Cambios::NINGUNO }, true), "tocar a la hora actual con permiso de escribir")?;
    niega(
        u1.cambiar("/perm/solo-dueno", &Cambios { modificacion: Some(t), ..Cambios::NINGUNO }, false),
        ErrorArchivos::NoPermitido,
        "fijar una hora cualquiera sin ser dueño",
    )?;
    // Montar y desmontar solo con todos los permisos.
    niega(u1.montar_temporal("/perm/publico", 0, &OpcionesMontar::default()), ErrorArchivos::SinPermiso, "montar sin todos los permisos")?;
    niega(u1.desmontar("/tmp", false), ErrorArchivos::SinPermiso, "desmontar sin todos los permisos")?;
    niega(u1.configurar(&Configuracion { plazo_ms: 1, ..Configuracion::default() }).map(|_| ()), ErrorArchivos::SinPermiso, "configurar sin todos los permisos")?;
    // ACCESO.
    exigir(ok(u1.acceso("/perm/solo-dueno", Acceso::LEER | Acceso::ESCRIBIR), "acceso")?, || String::from("ACCESO niega lo que se puede"))?;
    exigir(!ok(u1.acceso("/perm/ejecutable", Acceso::ESCRIBIR), "acceso")?, || String::from("ACCESO permite escribir lo ajeno"))?;
    // Ejecutar un archivo sin ningún bit de ejecución no se puede ni con todos los permisos.
    exigir(!ok(c.acceso("/perm/sin-ejecutar", Acceso::EJECUTAR), "acceso")?, || String::from("el dueño de la máquina puede ejecutar lo que no es ejecutable"))?;
    exigir(ok(c.acceso("/perm/ejecutable", Acceso::EJECUTAR), "acceso")?, || String::from("no puede ejecutar lo ejecutable"))?;
    // El dueño de la máquina lo puede todo, incluso lo 700 de otro.
    exigir(ok(c.leer_todo("/perm/privado/secreto"), "leer como dueño de la máquina")? == b"secreto", || String::from("el dueño de la máquina no pudo leer"))?;
    Ok(dice(
        "dos usuarios sin permisos especiales frente a archivos y directorios 700, 755, 644, 600 y 1777",
        "bien; cada negación llegó como SinPermiso, o NoPermitido lo reservado al dueño",
    ))
}

fn conexiones(c: &Cliente, detalle: &mut Vec<String>) -> R {
    let u1 = ok(c.crear_conexion(&usuario(1000), 0), "conexión de 1000")?;
    // Un usuario común solo puede copiar su propia credencial, no elegir otra.
    ok(u1.crear_conexion(&usuario(1000), 0), "copia de la propia")?;
    niega(u1.crear_conexion(&usuario(2000), 0).map(|_| ()), ErrorArchivos::SinPermiso, "tomar la credencial de otro")?;
    niega(u1.crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0).map(|_| ()), ErrorArchivos::SinPermiso, "tomar todos los permisos")?;
    niega(u1.crear_conexion(&usuario(1000), Cliente::DELEGAR).map(|_| ()), ErrorArchivos::SinPermiso, "delegar sin poder")?;
    // El servicio de usuarios: una conexión con DELEGAR da una a cada sesión.
    let delegado = ok(c.crear_conexion(&usuario(5000), Cliente::DELEGAR), "conexión delegada")?;
    let (cred, delega) = ok(delegado.credencial(), "credencial del delegado")?;
    exigir(delega && cred.usuario == 5000 && !cred.todos_los_permisos, || format!("credencial del delegado: {:?} delega {}", cred, delega))?;
    let mut con_grupos = usuario(1234);
    con_grupos.agregar_grupo(77);
    con_grupos.agregar_grupo(88);
    let sesion = ok(delegado.crear_conexion(&con_grupos, 0), "sesión de 1234")?;
    let (cred, delega) = ok(sesion.credencial(), "credencial de la sesión")?;
    exigir(cred == con_grupos && !delega, || format!("credencial de la sesión: {:?}", cred))?;
    niega(delegado.crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0).map(|_| ()), ErrorArchivos::SinPermiso, "el delegado dando todos los permisos")?;
    niega(delegado.crear_conexion(&usuario(1), Cliente::DELEGAR).map(|_| ()), ErrorArchivos::SinPermiso, "el delegado delegando")?;
    // Un grupo adicional da acceso: archivo del grupo 77, 060.
    ok(c.escribir_archivo("/grupo77", b"del grupo", 0o640), "crear de grupo")?;
    ok(c.cambiar("/grupo77", &Cambios { grupo: Some(77), ..Cambios::NINGUNO }, false), "chgrp")?;
    exigir(ok(sesion.leer_todo("/grupo77"), "leer por grupo adicional")? == b"del grupo", || String::from("el grupo adicional no dio acceso"))?;
    niega(u1.leer_todo("/grupo77"), ErrorArchivos::SinPermiso, "sin el grupo no se lee un 640")?;
    detalle.push(String::from("credencial 1234 con grupos 77 y 88 por una conexión delegada"));
    Ok(dice(
        "pidió conexiones con otras credenciales desde el dueño, desde un usuario común y desde una conexión delegada",
        "bien; solo el dueño elige credenciales y el delegado nunca da todos los permisos",
    ))
}

fn revocar(c: &Cliente, detalle: &mut Vec<String>) -> R {
    ok(c.escribir_archivo("/rev-dato", b"datos de la revocacion", 0o644), "crear /rev-dato")?;
    let antes = ok(c.estadisticas(), "estadísticas")?;
    // La cadena: el dueño crea una conexión delegada, esta una sesión, y la
    // sesión una copia suya; la delegada crea además una hermana de la sesión.
    let delegado = ok(c.crear_conexion(&usuario(5001), Cliente::DELEGAR), "conexión delegada")?;
    let sesion = ok(delegado.crear_conexion(&usuario(1001), 0), "sesión")?;
    let copia = ok(sesion.crear_conexion(&usuario(1001), 0), "copia de la sesión")?;
    let hermana = ok(delegado.crear_conexion(&usuario(1002), 0), "hermana")?;
    exigir(sesion.clave() != 0 && sesion.clave() != copia.clave() && copia.clave() != hermana.clave(), || {
        format!("las claves de las conexiones no son distintas: {} {} {}", sesion.clave(), copia.clave(), hermana.clave())
    })?;
    // Lo que tienen abierto y mapeado (el mapeo cuenta en las estadísticas).
    let abierto = ok(sesion.abrir_lectura("/rev-dato"), "abrir por la sesión")?;
    let mapeado = ok(abierto.mapear(false), "mapear por la sesión")?;
    let abierto_copia = ok(copia.abrir_lectura("/rev-dato"), "abrir por la copia")?;
    exigir(ok(c.estadisticas(), "estadísticas")?.mapeos == antes.mapeos + 1, || String::from("el mapeo de la sesión no figura en las estadísticas"))?;
    exigir(mapeado.tamano > 0, || String::from("el mapeo es de 0 bytes"))?;
    // Quién no puede revocar: ni una hermana, ni ella misma, ni una descendiente a su ascendiente.
    niega(sesion.revocar(&hermana).map(|_| ()), ErrorArchivos::SinPermiso, "una conexión revoca a otra que no creó")?;
    niega(hermana.revocar(&sesion).map(|_| ()), ErrorArchivos::SinPermiso, "una hermana revoca")?;
    niega(sesion.revocar(&sesion).map(|_| ()), ErrorArchivos::SinPermiso, "una conexión se revoca a sí misma")?;
    niega(copia.revocar(&sesion).map(|_| ()), ErrorArchivos::SinPermiso, "una descendiente revoca a su ascendiente")?;
    niega(delegado.revocar_clave(0).map(|_| ()), ErrorArchivos::ArgumentoInvalido, "revocar la clave 0 (una conexión que no se creó con crear_conexion)")?;
    niega(delegado.revocar_clave(u64::MAX - 7).map(|_| ()), ErrorArchivos::NoExiste, "revocar una clave que no existe")?;
    // Mientras tanto, todo sigue valiendo.
    exigir(ok(copia.leer_todo("/rev-dato"), "leer por la copia")? == b"datos de la revocacion", || String::from("la copia no lee"))?;
    // La revoca quien la creó: la sesión y su copia (la que se creó desde ella) quedan revocadas; la hermana no.
    let n = ok(delegado.revocar(&sesion), "revocar la sesión desde quien la creó")?;
    detalle.push(format!("revocar la sesión revocó {} conexiones (ella y su copia)", n));
    exigir(n == 2, || format!("se revocaron {} conexiones y se esperaban 2 (la sesión y su copia)", n))?;
    niega(sesion.leer_todo("/rev-dato"), ErrorArchivos::Revocada, "leer por la sesión revocada")?;
    niega(sesion.escribir_archivo("/rev-nuevo", b"x", 0o644), ErrorArchivos::Revocada, "escribir por la sesión revocada")?;
    niega(sesion.credencial().map(|_| ()), ErrorArchivos::Revocada, "preguntar la credencial por la sesión revocada")?;
    niega(sesion.estadisticas().map(|_| ()), ErrorArchivos::Revocada, "estadísticas por la sesión revocada")?;
    niega(sesion.crear_conexion(&usuario(1001), 0).map(|_| ()), ErrorArchivos::Revocada, "crear una conexión por la sesión revocada")?;
    niega(copia.leer_todo("/rev-dato"), ErrorArchivos::Revocada, "leer por la copia de la revocada")?;
    niega(copia.credencial().map(|_| ()), ErrorArchivos::Revocada, "la credencial por la copia de la revocada")?;
    // Sus archivos abiertos se cerraron y su mapeo se quitó.
    let mut buf = [0u8; 8];
    niega(abierto.leer(&mut buf).map(|_| ()), ErrorArchivos::Revocada, "leer un archivo abierto de la revocada")?;
    niega(abierto_copia.leer(&mut buf).map(|_| ()), ErrorArchivos::Revocada, "leer un archivo abierto de la copia")?;
    let despues = ok(c.estadisticas(), "estadísticas")?;
    exigir(despues.mapeos == antes.mapeos, || format!("quedan {} mapeos y había {}: la revocación no quitó el mapeo", despues.mapeos, antes.mapeos))?;
    exigir(despues.conexiones_revocadas >= antes.conexiones_revocadas + 2, || String::from("las estadísticas no cuentan las conexiones revocadas"))?;
    exigir(despues.rechazadas_por_revocada >= 5, || format!("las estadísticas cuentan {} peticiones rechazadas por revocada", despues.rechazadas_por_revocada))?;
    // El texto del error es claro (D-035).
    let texto = match sesion.leer_todo("/rev-dato") {
        Err(ErrorServicio::Archivos { texto, .. }) => texto,
        otro => return Err(Falla::texto(format!("se esperaba un error de archivos y llegó {:?}", otro.map(|_| ())))),
    };
    exigir(texto.contains("revocada") && texto.contains("abrir") && texto.contains("quien la creó"), || {
        format!("el texto del error no dice qué pasó ni qué se pidió: «{}»", texto)
    })?;
    detalle.push(format!("texto del error: {}", texto));
    // La hermana no se tocó; revocar de nuevo no hace nada.
    exigir(ok(hermana.leer_todo("/rev-dato"), "leer por la hermana")? == b"datos de la revocacion", || String::from("la hermana dejó de leer"))?;
    exigir(ok(delegado.revocar(&sesion), "revocar otra vez")? == 0, || String::from("revocar de nuevo revocó algo más"))?;
    // La revoca un ascendiente lejano: el dueño, que creó a la delegada.
    exigir(ok(c.revocar(&hermana), "el dueño revoca a la hermana")? == 1, || String::from("el dueño no revocó a la hermana"))?;
    niega(hermana.leer_todo("/rev-dato"), ErrorArchivos::Revocada, "leer por la hermana revocada")?;
    exigir(ok(delegado.credencial(), "credencial del delegado")?.0.usuario == 5001, || String::from("revocar a las hijas tocó a la delegada"))?;
    // Revocar a la delegada revoca a todo lo que se creó desde ella.
    let otra = ok(delegado.crear_conexion(&usuario(1003), 0), "otra sesión")?;
    exigir(ok(c.revocar(&delegado), "el dueño revoca a la delegada")? >= 2, || String::from("revocar a la delegada no alcanzó a la sesión que creó"))?;
    niega(otra.leer_todo("/rev-dato"), ErrorArchivos::Revocada, "leer por una conexión creada desde la delegada revocada")?;
    // Al cerrar el canal de una conexión revocada, el servicio la olvida.
    let con_cadena = despues.conexiones;
    drop(abierto);
    drop(abierto_copia);
    drop(mapeado);
    drop(sesion);
    drop(copia);
    drop(hermana);
    drop(otra);
    drop(delegado);
    let olvidadas = espera(2000, || Ok(ok(c.estadisticas(), "estadísticas")?.conexiones + 4 <= con_cadena))?;
    exigir(olvidadas, || String::from("el servicio no olvidó las conexiones revocadas cuyo canal se cerró"))?;
    // La clave de una conexión olvidada ya no existe.
    niega(c.revocar_clave(u64::MAX / 2).map(|_| ()), ErrorArchivos::NoExiste, "revocar una conexión que ya no está")?;
    Ok(dice(
        "revocó conexiones desde quien las creó y desde un ascendiente, con descendientes, archivos abiertos y un mapeo",
        "bien; toda operación por una conexión revocada dice «revocada» y lo que tenía abierto se cierra",
    ))
}

fn espacios(c: &Cliente, detalle: &mut Vec<String>) -> R {
    ok(c.escribir_archivo("/visible", b"del principal", 0o644), "crear /visible")?;
    let cred = Credencial::dueno_de_la_maquina(0, 0);
    // Un espacio nuevo: solo su raíz vacía.
    let nuevo = ok(c.crear_conexion(&cred, Cliente::ESPACIO_NUEVO), "espacio nuevo")?;
    niega(nuevo.abrir_lectura("/visible"), ErrorArchivos::NoExiste, "el espacio nuevo no ve lo del principal")?;
    ok(nuevo.escribir_archivo("/del-nuevo", b"del nuevo", 0o644), "crear en el nuevo")?;
    niega(c.abrir_lectura("/del-nuevo"), ErrorArchivos::NoExiste, "el principal no ve lo del nuevo")?;
    let m = ok(nuevo.montajes(), "montajes del nuevo")?;
    exigir(m.len() == 1, || format!("el espacio nuevo tiene {} montajes", m.len()))?;
    // Una copia: ve los montajes, y lo que monte después es suyo.
    let copia = ok(c.crear_conexion(&cred, Cliente::ESPACIO_COPIA), "espacio copia")?;
    exigir(ok(copia.leer_todo("/tmp/x/dato"), "leer lo montado en el principal")? == b"en el temporal", || String::from("la copia no ve los montajes del principal"))?;
    let en_copia = ok(copia.montajes(), "montajes de la copia")?.len();
    let en_principal = ok(c.montajes(), "montajes del principal")?.len();
    exigir(en_copia == en_principal, || format!("la copia tiene {} montajes y el principal {}", en_copia, en_principal))?;
    ok(copia.crear_directorio("/solo-copia", 0o755), "mkdir en la copia")?;
    ok(copia.montar_temporal("/solo-copia", 0, &OpcionesMontar::default()), "montar en la copia")?;
    exigir(ok(c.montajes(), "montajes")?.len() == en_principal, || String::from("montar en la copia cambió el principal"))?;
    // Los volúmenes son los mismos, así que el directorio hecho en la raíz se ve en los dos; lo que
    // cada espacio tiene aparte son los montajes: lo escrito en el de la copia solo lo ve ella.
    ok(copia.escribir_archivo("/solo-copia/dentro", b"en el montaje de la copia", 0o644), "escribir en el montaje de la copia")?;
    exigir(ok(copia.leer_todo("/solo-copia/dentro"), "leer en la copia")? == b"en el montaje de la copia", || String::from("la copia no lee lo que escribió en su montaje"))?;
    exigir(ok(c.directorio("/solo-copia"), "leer el directorio desde el principal")?.iter().all(|e| e.nombre != b"dentro"), || {
        String::from("el principal ve el contenido del montaje de la copia")
    })?;
    niega(c.abrir_lectura("/solo-copia/dentro"), ErrorArchivos::NoExiste, "el principal no ve lo montado en la copia")?;
    // Al cerrar la última conexión del espacio, desaparece con sus montajes.
    let antes = ok(c.estadisticas(), "estadisticas")?;
    drop(copia);
    drop(nuevo);
    let desaparecen = espera(2000, || {
        let e = ok(c.estadisticas(), "estadisticas")?;
        Ok(e.espacios + 2 <= antes.espacios)
    })?;
    detalle.push(format!("espacios antes de cerrar las dos conexiones: {}", antes.espacios));
    exigir(desaparecen, || String::from("los espacios de las conexiones cerradas no desaparecieron"))?;
    Ok(dice("creó un espacio nuevo y una copia, y comprobó que son independientes del principal", "bien; desaparecen al cerrar su última conexión"))
}

fn diferencia(antes: &Estadisticas, ahora: &Estadisticas) -> String {
    format!(
        "páginas: +{} aciertos, +{} fallos; formato: +{} lecturas; bloques: +{} aciertos, +{} del aparato",
        ahora.paginas_aciertos - antes.paginas_aciertos,
        ahora.paginas_fallos - antes.paginas_fallos,
        ahora.formato_lecturas - antes.formato_lecturas,
        ahora.bloques_aciertos - antes.bloques_aciertos,
        ahora.aparato_bloques_leidos - antes.aparato_bloques_leidos
    )
}

fn cache(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let imagen = copiar_imagen(inicio, "fat12.img")?;
    ok(c.crear_directorio("/cch", 0o755), "mkdir /cch")?;
    ok(c.montar_memoria("/cch", &imagen, "", &OpcionesMontar::default()), "montar")?;
    let ruta = "/cch/Documentos con nombre largo/lineas.txt";
    let e0 = ok(c.estadisticas(), "estadísticas")?;
    let primera = ok(c.leer_todo(ruta), "primera lectura")?;
    let e1 = ok(c.estadisticas(), "estadísticas")?;
    let segunda = ok(c.leer_todo(ruta), "segunda lectura")?;
    let e2 = ok(c.estadisticas(), "estadísticas")?;
    detalle.push(format!("primera lectura: {}", diferencia(&e0, &e1)));
    detalle.push(format!("segunda lectura: {}", diferencia(&e1, &e2)));
    exigir(primera == lineas() && segunda == primera, || String::from("las dos lecturas no dan lo mismo"))?;
    exigir(e1.formato_lecturas > e0.formato_lecturas && e1.aparato_bloques_leidos > e0.aparato_bloques_leidos, || {
        String::from("la primera lectura no fue al formato y al aparato")
    })?;
    exigir(e2.formato_lecturas == e1.formato_lecturas, || {
        format!("la segunda lectura fue al formato {} veces", e2.formato_lecturas - e1.formato_lecturas)
    })?;
    exigir(e2.aparato_bloques_leidos == e1.aparato_bloques_leidos, || {
        format!("la segunda lectura leyó {} bloques del aparato", e2.aparato_bloques_leidos - e1.aparato_bloques_leidos)
    })?;
    exigir(e2.paginas_aciertos > e1.paginas_aciertos && e2.paginas_fallos == e1.paginas_fallos, || {
        String::from("la segunda lectura no salió toda de la caché de páginas")
    })?;
    // Un archivo distinto en el mismo volumen: el formato lo lee, pero los
    // bloques de los metadatos ya estaban en la caché de bloques.
    let antes = ok(c.estadisticas(), "estadísticas")?;
    ok(c.leer_todo("/cch/LEEME.TXT"), "leer LEEME.TXT")?;
    let despues = ok(c.estadisticas(), "estadísticas")?;
    exigir(despues.bloques_aciertos > antes.bloques_aciertos, || String::from("la caché de bloques no atendió ninguna lectura de metadatos"))?;
    ok(c.desmontar("/cch", false), "desmontar")?;
    Ok(dice(
        "leyó dos veces un archivo de 24000 bytes de un FAT12 en memoria",
        format!("la segunda lectura salió de la caché ({})", diferencia(&e1, &e2)),
    ))
}

fn anticipada_y_limite(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let imagen = copiar_imagen(inicio, "fat32.img")?;
    ok(c.crear_directorio("/ant", 0o755), "mkdir /ant")?;
    ok(c.montar_memoria("/ant", &imagen, "", &OpcionesMontar::default()), "montar")?;
    let datos = patron(3, 400 * 1024);
    ok(c.escribir_archivo("/ant/GRANDE.BIN", &datos, 0o644), "crear un archivo de 400 KiB")?;
    // Se desmonta y se vuelve a montar para que la caché esté fría.
    ok(c.desmontar("/ant", false), "desmontar")?;
    ok(c.montar_memoria("/ant", &imagen, "", &OpcionesMontar::default()), "montar de nuevo")?;
    let antes = ok(c.estadisticas(), "estadísticas")?;
    {
        let a = ok(c.abrir_lectura("/ant/GRANDE.BIN"), "abrir")?;
        let mut leido = Vec::new();
        let mut buf = vec![0u8; 4096];
        loop {
            let n = ok(a.leer(&mut buf), "leer de a 4 KiB")?;
            leido.extend_from_slice(&buf[..n]);
            if n < buf.len() {
                break;
            }
        }
        exigir(leido == datos, || format!("la lectura en secuencia leyó {} bytes distintos", leido.len()))?;
    }
    let despues = ok(c.estadisticas(), "estadísticas")?;
    let lecturas_de_a_pagina = 100;
    detalle.push(format!(
        "{} páginas leídas en secuencia: {} anticipadas, {} lecturas al formato",
        lecturas_de_a_pagina,
        despues.paginas_anticipadas - antes.paginas_anticipadas,
        despues.formato_lecturas - antes.formato_lecturas
    ));
    exigir(despues.paginas_anticipadas > antes.paginas_anticipadas, || String::from("no hubo lectura anticipada"))?;
    exigir(despues.formato_lecturas - antes.formato_lecturas < lecturas_de_a_pagina, || {
        String::from("la lectura en secuencia fue al formato una vez por página")
    })?;
    // Un lector que salta no anticipa.
    let antes = ok(c.estadisticas(), "estadísticas")?;
    {
        let a = ok(c.abrir_lectura("/ant/GRANDE.BIN"), "abrir")?;
        let mut buf = [0u8; 16];
        for pos in [300_000u64, 5_000, 200_000, 90_000] {
            ok(a.leer_en(pos, &mut buf), "leer en un salto")?;
        }
    }
    let despues = ok(c.estadisticas(), "estadísticas")?;
    exigir(despues.paginas_anticipadas == antes.paginas_anticipadas, || String::from("anticipó en lecturas que saltan"))?;
    // Límite de la caché de páginas: al bajarlo se sueltan las limpias menos usadas.
    let config = ok(c.configurar(&Configuracion { maximo_paginas: 16, ..Configuracion::default() }), "configurar")?;
    exigir(config.maximo_paginas == 16, || String::from("la configuración no quedó"))?;
    exigir(ok(c.leer_todo("/ant/GRANDE.BIN"), "leer entero con el límite")? == datos, || String::from("con el límite bajo, el contenido cambió"))?;
    let e = ok(c.estadisticas(), "estadísticas")?;
    detalle.push(format!("con el máximo en 16 páginas: {} en la caché, {} desalojadas", e.paginas_en_cache, e.paginas_desalojadas));
    exigir(e.paginas_en_cache <= 16 && e.paginas_desalojadas > 0, || {
        format!("la caché tiene {} páginas con un máximo de 16", e.paginas_en_cache)
    })?;
    ok(c.configurar(&Configuracion { maximo_paginas: 16_384, ..Configuracion::default() }), "restaurar")?;
    ok(c.desmontar("/ant", false), "desmontar")?;
    Ok(dice(
        "leyó 400 KiB en secuencia de un FAT32 recién montado, con saltos y con un máximo de 16 páginas",
        "bien; anticipa en secuencia, no al saltar, y respeta el máximo",
    ))
}

fn diferida(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let imagen = copiar_imagen(inicio, "fat12.img")?;
    ok(c.crear_directorio("/dif", 0o755), "mkdir /dif")?;
    ok(c.montar_memoria("/dif", &imagen, "", &OpcionesMontar::default()), "montar")?;
    let anterior = ok(c.configurar(&Configuracion { plazo_ms: 1200, ..Configuracion::default() }), "configurar el plazo")?;
    let _ = anterior;
    // 1. Pasado el plazo.
    let a = [b"PATRON-DIFERIDO-UNO-".as_slice(), &patron(1, 200)].concat();
    ok(c.escribir_archivo("/dif/UNO.TXT", &a, 0o644), "crear UNO.TXT")?;
    exigir(ok(c.leer_todo("/dif/UNO.TXT"), "leer UNO.TXT")? == a, || String::from("lo escrito no se lee"))?;
    let marca_a = &a[..40];
    exigir(!imagen_contiene(&imagen, marca_a)?, || String::from("lo escrito llegó al aparato antes del plazo"))?;
    let inicio_espera = Instante::ahora();
    let llego = espera(6000, || imagen_contiene(&imagen, marca_a))?;
    let tardo = inicio_espera.transcurrido();
    detalle.push(format!("pasado el plazo de 1200 ms llegó al aparato a los {}", tardo));
    exigir(llego, || String::from("a los 6 s lo escrito no había llegado al aparato"))?;
    // 2. Con vaciar, en el acto.
    let b = [b"PATRON-VACIADO-DOS-".as_slice(), &patron(2, 200)].concat();
    let f = ok(c.crear("/dif/DOS.TXT", 0o644), "crear DOS.TXT")?;
    ok(f.escribir(&b), "escribir DOS.TXT")?;
    exigir(!imagen_contiene(&imagen, &b[..40])?, || String::from("DOS.TXT llegó antes de vaciar"))?;
    ok(f.vaciar(), "vaciar el archivo")?;
    exigir(imagen_contiene(&imagen, &b[..40])?, || String::from("tras vaciar el archivo, DOS.TXT no está en el aparato"))?;
    drop(f);
    // 3. Vaciar un montaje.
    let montaje = ok(c.montajes(), "montajes")?.iter().find(|m| m.punto == "/dif").map(|m| m.id).ok_or_else(|| Falla::texto("no está el montaje"))?;
    let t = [b"PATRON-MONTAJE-TRES-".as_slice(), &patron(3, 200)].concat();
    ok(c.escribir_archivo("/dif/TRES.TXT", &t, 0o644), "crear TRES.TXT")?;
    ok(c.vaciar_montaje(montaje), "vaciar el montaje")?;
    exigir(imagen_contiene(&imagen, &t[..40])?, || String::from("tras vaciar el montaje, TRES.TXT no está en el aparato"))?;
    // 4. Vaciar todo.
    let q = [b"PATRON-TODO-CUATRO-".as_slice(), &patron(4, 200)].concat();
    ok(c.escribir_archivo("/dif/CUATRO.TXT", &q, 0o644), "crear CUATRO.TXT")?;
    ok(c.vaciar_todo(), "vaciar todo")?;
    exigir(imagen_contiene(&imagen, &q[..40])?, || String::from("tras vaciar todo, CUATRO.TXT no está en el aparato"))?;
    // 5. Al desmontar, todo al medio.
    let d = [b"PATRON-DESMONTAR-CINCO-".as_slice(), &patron(5, 200)].concat();
    ok(c.escribir_archivo("/dif/CINCO.TXT", &d, 0o644), "crear CINCO.TXT")?;
    exigir(!imagen_contiene(&imagen, &d[..40])?, || String::from("CINCO.TXT llegó antes de desmontar"))?;
    ok(c.desmontar("/dif", false), "desmontar")?;
    exigir(imagen_contiene(&imagen, &d[..40])?, || String::from("tras desmontar, CINCO.TXT no está en el aparato"))?;
    // 6. Demasiado sucio: pasa de un máximo y se lleva sin esperar el plazo.
    ok(c.configurar(&Configuracion { plazo_ms: 60_000, maximo_sucio_paginas: 8, ..Configuracion::default() }), "configurar el exceso")?;
    ok(c.montar_memoria("/dif", &imagen, "fat", &OpcionesMontar::default()), "montar de nuevo")?;
    let e0 = ok(c.estadisticas(), "estadísticas")?;
    let grande = [b"PATRON-EXCESO-SEIS-".as_slice(), &patron(6, 100 * 1024)].concat();
    ok(c.escribir_archivo("/dif/SEIS.BIN", &grande, 0o644), "crear SEIS.BIN")?;
    let por_exceso = espera(4000, || {
        let e = ok(c.estadisticas(), "estadísticas")?;
        Ok(e.vaciados_por_exceso > e0.vaciados_por_exceso)
    })?;
    exigir(por_exceso, || String::from("pasar el máximo de sucio no llevó nada al medio sin esperar el plazo"))?;
    exigir(imagen_contiene(&imagen, &grande[..40])?, || String::from("el exceso de sucio no llegó al aparato"))?;
    ok(c.configurar(&Configuracion { plazo_ms: 5000, maximo_sucio_paginas: 4096, ..Configuracion::default() }), "restaurar")?;
    ok(c.desmontar("/dif", false), "desmontar")?;
    Ok(dice(
        "escribió en un FAT12 en memoria y miró cuándo llega a la imagen",
        "bien; no antes del plazo, y sí con el plazo, con vaciar (archivo, montaje y todo), al desmontar y por exceso de sucio",
    ))
}

fn memoria_compartida(c: &Cliente, detalle: &mut Vec<String>) -> R {
    let largo = 300 * 1024u64;
    let datos = patron(8, largo as usize);
    let origen = Memoria::crear(largo).en("MemoriaCrear")?;
    origen.escribir(0, &datos).en("MemoriaEscribir")?;
    let a = ok(c.crear("/tmp/mem.bin", 0o644), "crear")?;
    let n = ok(a.escribir_desde_memoria(0, &origen, 0, largo), "escribir desde memoria")?;
    exigir(n == largo, || format!("escribió {} de {} bytes", n, largo))?;
    let destino = Memoria::crear(largo + 4096).en("MemoriaCrear")?;
    let leidos = ok(a.leer_a_memoria(0, &destino, 4096, largo), "leer a memoria")?;
    exigir(leidos == largo, || format!("leyó {} de {} bytes", leidos, largo))?;
    let mut vuelta = vec![0u8; largo as usize];
    destino.leer(4096, &mut vuelta).en("MemoriaLeer")?;
    exigir(vuelta == datos, || String::from("lo leído a memoria no coincide con lo escrito"))?;
    // Más allá del final: se lee lo que hay.
    let corto = ok(a.leer_a_memoria(largo - 10, &destino, 0, 100), "leer pasando el final")?;
    exigir(corto == 10, || format!("al pasar el final leyó {} bytes", corto))?;
    detalle.push(format!("{} KiB en un solo mensaje por memoria compartida", largo / 1024));
    drop(a);
    ok(c.borrar("/tmp/mem.bin"), "borrar")?;
    Ok(dice("pasó 300 KiB entre una memoria compartida y un archivo, en los dos sentidos", "bien"))
}

fn mapear(c: &Cliente, detalle: &mut Vec<String>) -> R {
    const PAGINA: usize = 4096;
    let datos = patron(11, 3 * PAGINA + 100);
    ok(c.escribir_archivo("/mapa.bin", &datos, 0o644), "crear /mapa.bin")?;
    let a = ok(c.abrir("/mapa.bin", archivos::protocolo::abrir::LEER | archivos::protocolo::abrir::ESCRIBIR, 0), "abrir")?;
    let m = ok(a.mapear(false), "mapear de solo lectura")?;
    exigir(m.tamano == 4 * PAGINA as u64, || format!("el mapeo cubre {} bytes", m.tamano))?;
    let mapa = Mapeo::de(&m.memoria, m.tamano as usize, mapeo::LEER)?;
    let e0 = ok(c.estadisticas(), "estadísticas")?;
    for (i, esperado) in datos.iter().enumerate().step_by(997) {
        let v = mapa.leer_u8(i)?;
        exigir(v == *esperado, || format!("el byte {} del mapeo es {:#x} y el archivo tiene {:#x}", i, v, esperado))?;
    }
    exigir(mapa.leer_u8(3 * PAGINA + 100)? == 0, || String::from("pasado el final del archivo, el mapeo no lee ceros"))?;
    let e1 = ok(c.estadisticas(), "estadísticas")?;
    detalle.push(format!("{} mapeos activos; la lectura del mapeo usó la caché de páginas ({} aciertos nuevos)", e1.mapeos, e1.paginas_aciertos - e0.paginas_aciertos));
    // Lo que se escribe con ESCRIBIR se ve en el mapeo (se invalidó).
    ok(a.escribir_en(10, b"ZZZ"), "escribir por el archivo")?;
    exigir(mapa.leer_u8(10)? == b'Z', || String::from("lo escrito con ESCRIBIR no se ve por el mapeo"))?;
    drop(mapa);
    ok(a.desmapear(m.clave), "desmapear")?;
    // Un mapeo escribible: lo que se escribe en él llega al archivo.
    let m = ok(a.mapear(true), "mapear escribible")?;
    let mapa = Mapeo::de(&m.memoria, m.tamano as usize, mapeo::LEER | mapeo::ESCRIBIR)?;
    mapa.escribir_u8(PAGINA + 5, 0xAB)?;
    mapa.escribir_u8(2 * PAGINA + 7, 0xCD)?;
    let leido = ok(c.leer_todo("/mapa.bin"), "leer por el archivo tras escribir en el mapeo")?;
    exigir(leido[PAGINA + 5] == 0xAB && leido[2 * PAGINA + 7] == 0xCD, || {
        format!("lo escrito en el mapeo no se ve por LEER: {:#x} y {:#x}", leido[PAGINA + 5], leido[2 * PAGINA + 7])
    })?;
    exigir(leido.len() == datos.len() && leido[..PAGINA] != [0u8; PAGINA] && leido[3 * PAGINA..] == datos[3 * PAGINA..], || {
        String::from("el archivo cambió fuera de lo escrito en el mapeo")
    })?;
    drop(mapa);
    ok(a.desmapear(m.clave), "desmapear")?;
    // Un mapeo escribible exige poder escribir el archivo abierto.
    drop(a);
    let solo_lectura = ok(c.abrir_lectura("/mapa.bin"), "abrir de solo lectura")?;
    niega(solo_lectura.mapear(true).map(|_| ()), ErrorArchivos::SinPermiso, "mapear para escribir lo abierto solo para leer")?;
    drop(solo_lectura);
    // Al cerrar la conexión, sus mapeos se sueltan.
    let efimera = ok(c.crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0), "conexión efímera")?;
    {
        let b = ok(efimera.abrir_lectura("/mapa.bin"), "abrir")?;
        let _m = ok(b.mapear(false), "mapear")?;
        exigir(ok(c.estadisticas(), "estadísticas")?.mapeos >= 1, || String::from("el mapeo no figura"))?;
        core::mem::forget(b);
    }
    drop(efimera);
    let suelto = espera(2000, || Ok(ok(c.estadisticas(), "estadísticas")?.mapeos == 0))?;
    exigir(suelto, || String::from("al cerrar la conexión no se soltó el mapeo"))?;
    Ok(dice(
        "mapeó un archivo de 3 páginas, lo leyó y lo escribió por el mapeo y por LEER/ESCRIBIR",
        "bien; el mapeo y las lecturas ven las mismas páginas de la caché",
    ))
}

fn final_(c: &Cliente, detalle: &mut Vec<String>) -> R {
    let e = ok(c.estadisticas(), "estadísticas")?;
    detalle.push(format!(
        "{} peticiones; páginas: {} en la caché, {} sucias, {} aciertos, {} fallos, {} anticipadas, {} desalojadas; formato: {} lecturas y {} escrituras",
        e.peticiones, e.paginas_en_cache, e.paginas_sucias, e.paginas_aciertos, e.paginas_fallos, e.paginas_anticipadas, e.paginas_desalojadas,
        e.formato_lecturas, e.formato_escrituras
    ));
    detalle.push(format!(
        "bloques: {} aciertos, {} fallos, {} en caché, {} sucios; aparato: {} leídos, {} escritos, {} vaciados",
        e.bloques_aciertos, e.bloques_fallos, e.bloques_en_cache, e.bloques_sucios, e.aparato_bloques_leidos, e.aparato_bloques_escritos, e.aparato_vaciados
    ));
    detalle.push(format!(
        "vaciados: {} por plazo, {} por exceso, {} pedidos, {} fallos; {} conexiones, {} espacios, {} montajes, {} volúmenes",
        e.vaciados_por_plazo, e.vaciados_por_exceso, e.vaciados_pedidos, e.fallos_de_vaciado, e.conexiones, e.espacios, e.montajes, e.volumenes
    ));
    exigir(e.vaciados_por_plazo >= 1 && e.vaciados_por_exceso >= 1 && e.vaciados_pedidos >= 1, || {
        String::from("los contadores de vaciado no reflejan lo que se hizo")
    })?;
    // Los fallos de vaciado esperados son dos: el del temporal lleno y el de la
    // credencial común que llega a la reserva de ext4.
    exigir(e.fallos_de_vaciado <= 2, || {
        format!("hubo {} fallos de vaciado y se esperaban a lo más dos: el del temporal lleno y el de la reserva de ext4", e.fallos_de_vaciado)
    })?;
    let montajes = ok(c.montajes(), "montajes")?;
    for m in &montajes {
        detalle.push(format!("montaje {}: «{}» {} ({}), padre {}, {} abiertos", m.id, m.punto, m.formato, m.origen, m.padre, m.abiertos));
    }
    Ok(dice("leyó los contadores y los montajes del servicio", format!("{} montajes", montajes.len())))
}

// ---------------------------------------------------------------------------
// ext4, Btrfs y NTFS por el servicio
// ---------------------------------------------------------------------------

const LEEME_EXT4: &[u8] = b"Nuvarok: volumen ext4 de prueba.\n";

fn en_linea(n: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for i in 0..n {
        v.extend_from_slice(format!("en linea {:04}\n", i).as_bytes());
    }
    v
}

/// Copia a un objeto de memoria propio una imagen de `BTRFS.IMG` (un
/// paquete de imágenes: «NVBTRFS1», cantidad, y por imagen nombre, tamaño y
/// tramos sin sus bloques en cero).
fn imagen_btrfs(inicio: &Inicio, nombre: &str) -> Result<Memoria, Falla> {
    let m = inicio
        .programa("btrfs.img")
        .ok_or_else(|| Falla::con_error("btrfs.img no vino en el paquete de arranque", nv::Error::NoEncontrado))?;
    let total = m.tamano().en("MemoriaTamano")? as usize;
    let mut d = vec![0u8; total];
    m.leer(0, &mut d).en("MemoriaLeer(btrfs.img)")?;
    let mut p = 0usize;
    let mut toma = |n: usize| -> Result<core::ops::Range<usize>, Falla> {
        if p + n > d.len() {
            return Err(Falla::texto(format!("btrfs.img se corta en {}", p)));
        }
        p += n;
        Ok(p - n..p)
    };
    let r = toma(8)?;
    exigir(&d[r] == b"NVBTRFS1", || String::from("btrfs.img no empieza con «NVBTRFS1»"))?;
    let r = toma(4)?;
    let cantidad = u32::from_le_bytes(d[r].try_into().unwrap_or([0; 4]));
    for _ in 0..cantidad {
        let r = toma(2)?;
        let ln = u16::from_le_bytes(d[r].try_into().unwrap_or([0; 2])) as usize;
        let r = toma(ln)?;
        let este = String::from_utf8_lossy(&d[r]).into_owned();
        let r = toma(8)?;
        let tam = u64::from_le_bytes(d[r].try_into().unwrap_or([0; 8]));
        let r = toma(4)?;
        let tramos = u32::from_le_bytes(d[r].try_into().unwrap_or([0; 4]));
        let copia = if este == nombre { Some(Memoria::crear(tam).en("MemoriaCrear(btrfs)")?) } else { None };
        for _ in 0..tramos {
            let r = toma(8)?;
            let pos = u64::from_le_bytes(d[r].try_into().unwrap_or([0; 8]));
            let r = toma(4)?;
            let largo = u32::from_le_bytes(d[r].try_into().unwrap_or([0; 4])) as usize;
            let r = toma(largo)?;
            if let Some(c) = &copia {
                c.escribir(pos, &d[r]).en("MemoriaEscribir(btrfs)")?;
            }
        }
        if let Some(c) = copia {
            return Ok(c);
        }
    }
    Err(Falla::texto(format!("btrfs.img no trae {}", nombre)))
}

/// Monta, y exige que no haya quedado de solo lectura.
fn montar_con_escritura(c: &Cliente, punto: &str, imagen: &Memoria, opciones: &OpcionesMontar, que: &str) -> Result<u32, Falla> {
    let m = ok(c.montar_memoria_explicado(punto, imagen, "", opciones), que)?;
    exigir(!m.resultado.solo_lectura, || format!("{}: quedó de solo lectura: {}", que, m.resultado.motivo_solo_lectura))?;
    Ok(m.id)
}

fn escribir_y_comprobar(c: &Cliente, punto: &str, detalle: &mut Vec<String>) -> Result<Vec<u8>, Falla> {
    let datos = patron(21, 300 * 1024);
    ok(c.crear_directorio(&format!("{}/nuevo", punto), 0o755), "mkdir nuevo")?;
    ok(c.escribir_archivo(&format!("{}/nuevo/datos.bin", punto), &datos, 0o644), "crear datos.bin")?;
    ok(c.escribir_archivo(&format!("{}/nuevo/chico.txt", punto), b"chico", 0o644), "crear chico.txt")?;
    ok(c.crear_simbolico(&format!("{}/nuevo/enlace", punto), "chico.txt"), "enlace simbólico")?;
    // Renombrar sobre un destino que existe.
    ok(c.escribir_archivo(&format!("{}/nuevo/temp", punto), b"reemplazo", 0o644), "crear temp")?;
    ok(c.renombrar(&format!("{}/nuevo/temp", punto), &format!("{}/nuevo/chico.txt", punto)), "renombrar sobre un existente")?;
    exigir(ok(c.leer_todo(&format!("{}/nuevo/chico.txt", punto)), "leer chico.txt")? == b"reemplazo", || {
        String::from("renombrar sobre un destino existente no dejó el contenido del origen")
    })?;
    niega(c.leer_todo(&format!("{}/nuevo/temp", punto)), ErrorArchivos::NoExiste, "el origen del renombrado ya no está")?;
    let leido = ok(c.leer_todo(&format!("{}/nuevo/datos.bin", punto)), "leer datos.bin")?;
    exigir(leido == datos, || String::from("datos.bin no se lee igual a lo escrito"))?;
    detalle.push(format!("{}: escribió 300 KiB, un enlace simbólico y un renombrado sobre un existente", punto));
    Ok(datos)
}

fn verificar_tras_remontar(c: &Cliente, punto: &str, datos: &[u8]) -> Result<(), Falla> {
    let leido = ok(c.leer_todo(&format!("{}/nuevo/datos.bin", punto)), "leer datos.bin tras remontar")?;
    exigir(leido == datos, || format!("{}: datos.bin tras remontar no coincide ({} bytes)", punto, leido.len()))?;
    exigir(ok(c.leer_todo(&format!("{}/nuevo/chico.txt", punto)), "chico.txt")? == b"reemplazo", || {
        format!("{}: chico.txt tras remontar no es lo escrito", punto)
    })?;
    exigir(ok(c.leer_enlace(&format!("{}/nuevo/enlace", punto)), "leer el enlace")? == b"chico.txt", || {
        format!("{}: el enlace simbólico no sobrevivió", punto)
    })?;
    Ok(())
}

fn formato_ext4(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let imagen = copiar_imagen(inicio, "ext4.img")?;
    ok(c.crear_directorio("/ex", 0o755), "mkdir /ex")?;
    let id = montar_con_escritura(c, "/ex", &imagen, &OpcionesMontar::default(), "montar EXT4.IMG")?;
    let info = ok(c.info_volumen("/ex"), "info del volumen")?;
    detalle.push(format!("montaje {}: {} de {} bloques de {} bytes, {} libres", id, info.formato, info.bloques_totales, info.tamano_bloque, info.bloques_libres));
    exigir(info.formato == "ext4", || format!("el formato dice «{}»", info.formato))?;
    exigir(ok(c.leer_todo("/ex/leeme.txt"), "leer leeme.txt")? == LEEME_EXT4, || String::from("leeme.txt dice otra cosa"))?;
    exigir(ok(c.leer_todo("/ex/lineas.txt"), "leer lineas.txt")? == lineas(), || String::from("lineas.txt no coincide"))?;
    let docs = sin_puntos(ok(c.directorio("/ex/docs"), "directorio docs")?);
    exigir(docs.len() == 200, || format!("docs lista {} entradas y tenía 200", docs.len()))?;
    exigir(ok(c.leer_enlace("/ex/corto"), "leer el enlace corto")? == b"leeme.txt", || String::from("el enlace «corto» dice otra cosa"))?;
    let a = ok(c.atributos("/ex/leeme.txt"), "atributos de leeme.txt")?;
    let d = ok(c.atributos("/ex/duro.txt"), "atributos de duro.txt")?;
    exigir(a.nodo == d.nodo && a.enlaces == 2, || format!("leeme.txt {:?} y duro.txt {:?} no son dos nombres del mismo nodo", a, d))?;
    let datos = escribir_y_comprobar(c, "/ex", detalle)?;
    let marca = &datos[..64];
    exigir(!imagen_contiene(&imagen, marca)?, || String::from("lo escrito llegó al medio antes de desmontar"))?;
    ok(c.desmontar("/ex", false), "desmontar /ex")?;
    exigir(imagen_contiene(&imagen, marca)?, || String::from("tras desmontar, lo escrito no está en el medio"))?;
    montar_con_escritura(c, "/ex", &imagen, &OpcionesMontar::default(), "montar de nuevo")?;
    verificar_tras_remontar(c, "/ex", &datos)?;
    exigir(ok(c.leer_todo("/ex/leeme.txt"), "leeme.txt")? == LEEME_EXT4, || String::from("lo que había antes se perdió"))?;
    ok(c.desmontar("/ex", false), "desmontar /ex")?;
    Ok(dice("montó EXT4.IMG sin saber que era ext4, la recorrió, escribió, desmontó y volvió a montar", "bien; todo estaba en el medio"))
}

fn reserva_ext4(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    // EXT4.IMG reserva bloques para el usuario 3000 y el grupo 4000 y para el
    // dueño de la máquina; una credencial común no los puede usar.
    let imagen = copiar_imagen(inicio, "ext4.img")?;
    ok(c.crear_directorio("/res", 0o755), "mkdir /res")?;
    montar_con_escritura(c, "/res", &imagen, &OpcionesMontar::default(), "montar EXT4.IMG")?;
    ok(c.crear_directorio("/res/p", 0o777), "mkdir /res/p")?;
    let info0 = ok(c.info_volumen("/res"), "info como dueño")?;
    let reservados = info0.bloques_libres - info0.bloques_disponibles;
    exigir(info0.bloques_disponibles == info0.bloques_libres, || String::from("el dueño de la máquina no ve todo como disponible"))?;
    let comun = ok(c.crear_conexion(&usuario(1000), 0), "conexión de 1000")?;
    let info1 = ok(comun.info_volumen("/res"), "info como común")?;
    let reservados = info1.bloques_libres - info1.bloques_disponibles;
    detalle.push(format!("{} bloques libres, {} reservados", info1.bloques_libres, reservados));
    exigir(reservados > 100, || format!("el volumen reserva {} bloques", reservados))?;
    // Una credencial común llena hasta la reserva y no más.
    let f = ok(comun.crear("/res/p/comun.bin", 0o644), "crear como común")?;
    let trozo = patron(5, 64 * 1024);
    let mut fallo = None;
    let mut guardados = 0u64;
    for _ in 0..400 {
        ok(f.escribir(&trozo), "escribir como común")?;
        if let Err(e) = f.vaciar() {
            fallo = Some(e);
            break;
        }
        guardados += trozo.len() as u64;
    }
    let Some(e) = fallo else { return Err(Falla::texto("la credencial común llenó el volumen entero sin tocar la reserva")) };
    exigir(e.es(ErrorArchivos::SinEspacio), || format!("se esperaba SinEspacio y llegó «{}»", e))?;
    detalle.push(format!("la credencial común se detuvo con: {}", e));
    let info2 = ok(c.info_volumen("/res"), "info tras llenar")?;
    exigir(info2.bloques_libres >= reservados, || format!("quedan {} libres y hay {} reservados", info2.bloques_libres, reservados))?;
    exigir(info2.bloques_libres < reservados + 64, || format!("se paró lejos de la reserva: {} libres", info2.bloques_libres))?;
    // Lo que no cupo se descarta; lo que llegó al medio se queda, para que lo
    // libre siga siendo solo la reserva (si se vaciara el archivo entero, el
    // dueño escribiría en bloques comunes y no en la reserva: E-100).
    ok(f.truncar(guardados), "truncar lo que no cupo")?;
    drop(f);
    // El dueño de la máquina sí puede usar la reserva.
    let antes = ok(c.info_volumen("/res"), "info antes de escribir como dueño")?.bloques_libres;
    exigir(antes < reservados + 64, || format!("después de descartar lo que no cupo quedan {} libres y hay {} reservados", antes, reservados))?;
    let g = ok(c.crear("/res/p/dueno.bin", 0o644), "crear como dueño")?;
    ok(g.escribir(&patron(6, 256 * 1024)), "escribir como dueño")?;
    ok(g.vaciar(), "vaciar lo del dueño en la reserva")?;
    let info3 = ok(c.info_volumen("/res"), "info tras escribir en la reserva")?;
    exigir(info3.bloques_libres < antes && info3.bloques_libres < reservados, || {
        format!("el dueño no gastó la reserva: {} libres antes, {} después, {} reservados", antes, info3.bloques_libres, reservados)
    })?;
    // El usuario reservado (3000) también.
    let ru = ok(c.crear_conexion(&usuario(3000), 0), "conexión de 3000")?;
    let h = ok(ru.crear("/res/p/reservado.bin", 0o644), "crear como 3000")?;
    ok(h.escribir(&patron(7, 64 * 1024)), "escribir como 3000")?;
    ok(h.vaciar(), "vaciar lo de 3000")?;
    drop((g, h));
    ok(c.desmontar("/res", false), "desmontar /res")?;
    Ok(dice(
        "una credencial común se detuvo en la reserva de ext4; el dueño de la máquina y el usuario reservado la usaron",
        format!("{} bloques reservados", reservados),
    ))
}

fn formato_btrfs(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let imagen = imagen_btrfs(inicio, "zstd.img")?;
    ok(c.crear_directorio("/bt", 0o755), "mkdir /bt")?;
    let opciones = OpcionesMontar { tamano_bloque: 4096, ..OpcionesMontar::default() };
    let id = montar_con_escritura(c, "/bt", &imagen, &opciones, "montar una imagen Btrfs")?;
    let info = ok(c.info_volumen("/bt"), "info del volumen")?;
    detalle.push(format!("montaje {}: {} de {} bloques de {} bytes", id, info.formato, info.bloques_totales, info.tamano_bloque));
    exigir(info.formato == "btrfs", || format!("el formato dice «{}»", info.formato))?;
    let mut comprimible = Vec::new();
    for i in 0..50_000 {
        comprimible.extend_from_slice(format!("linea comprimible {:07}\n", i).as_bytes());
    }
    exigir(ok(c.leer_todo("/bt/comprimible.txt"), "leer comprimible.txt")? == comprimible, || String::from("comprimible.txt no coincide"))?;
    exigir(ok(c.leer_todo("/bt/chico.txt"), "leer chico.txt")? == b"chico\n", || String::from("chico.txt dice otra cosa"))?;
    exigir(ok(c.leer_todo("/bt/inline.txt"), "leer inline.txt")? == en_linea(200)[..2000], || String::from("inline.txt no coincide"))?;
    let datos = escribir_y_comprobar(c, "/bt", detalle)?;
    ok(c.desmontar("/bt", false), "desmontar /bt")?;
    montar_con_escritura(c, "/bt", &imagen, &opciones, "montar de nuevo")?;
    verificar_tras_remontar(c, "/bt", &datos)?;
    exigir(ok(c.leer_todo("/bt/comprimible.txt"), "comprimible.txt")? == comprimible, || String::from("lo que había antes se perdió"))?;
    ok(c.desmontar("/bt", false), "desmontar /bt")?;
    Ok(dice("montó una imagen Btrfs comprimida con zstd, la recorrió, escribió, desmontó y volvió a montar", "bien"))
}

fn formato_ntfs(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let imagen = copiar_imagen(inicio, "ntfs.img")?;
    ok(c.crear_directorio("/nt", 0o755), "mkdir /nt")?;
    let id = montar_con_escritura(c, "/nt", &imagen, &OpcionesMontar::default(), "montar NTFS.IMG")?;
    let info = ok(c.info_volumen("/nt"), "info del volumen")?;
    detalle.push(format!("montaje {}: {} de {} bloques de {} bytes", id, info.formato, info.bloques_totales, info.tamano_bloque));
    exigir(info.formato == "ntfs", || format!("el formato dice «{}»", info.formato))?;
    exigir(ok(c.leer_todo("/nt/LEEME.TXT"), "leer LEEME.TXT")? == b"Nuvarok: volumen NTFS de prueba.\n", || String::from("LEEME.TXT dice otra cosa"))?;
    exigir(ok(c.leer_todo("/nt/Documentos con nombre largo/lineas.txt"), "leer lineas.txt")? == lineas(), || String::from("lineas.txt no coincide"))?;
    let a = ok(c.atributos("/nt/LEEME.TXT"), "atributos")?;
    exigir(a.dueno == 0 && a.grupo == 0, || format!("la propiedad de NTFS debía venir de las opciones: {:?}", a))?;
    let datos = escribir_y_comprobar(c, "/nt", detalle)?;
    ok(c.desmontar("/nt", false), "desmontar /nt")?;
    montar_con_escritura(c, "/nt", &imagen, &OpcionesMontar::default(), "montar de nuevo")?;
    verificar_tras_remontar(c, "/nt", &datos)?;
    exigir(ok(c.leer_todo("/nt/LEEME.TXT"), "LEEME.TXT")? == b"Nuvarok: volumen NTFS de prueba.\n", || String::from("lo que había antes se perdió"))?;
    ok(c.desmontar("/nt", false), "desmontar /nt")?;
    Ok(dice("montó NTFS.IMG, la recorrió, escribió, desmontó y volvió a montar", "bien"))
}

fn doble_montaje(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let imagen = copiar_imagen(inicio, "ext4.img")?;
    ok(c.crear_directorio("/dm", 0o755), "mkdir /dm")?;
    ok(c.crear_directorio("/dm2", 0o755), "mkdir /dm2")?;
    montar_con_escritura(c, "/dm", &imagen, &OpcionesMontar::default(), "montar")?;
    // La misma imagen otra vez, y una copia con el mismo identificador.
    let copia = copiar_imagen(inicio, "ext4.img")?;
    for (que, img) in [("la misma imagen", &imagen), ("una copia con el mismo identificador", &copia)] {
        let e = match c.montar_memoria("/dm2", img, "", &OpcionesMontar::default()) {
            Err(e) => e,
            Ok(_) => return Err(Falla::texto(format!("montó dos veces el mismo volumen ({})", que))),
        };
        detalle.push(format!("{}: {}", que, e));
        exigir(e.es(ErrorArchivos::Ocupado), || format!("{}: se esperaba Ocupado y llegó «{}»", que, e))?;
        let texto = format!("{}", e);
        exigir(texto.contains("ya está montado") && texto.contains("/dm"), || format!("el texto no dice dónde está montado: {}", texto))?;
    }
    // Lo rechazado no dejó nada montado ni tocó el volumen montado.
    exigir(!ok(c.montajes(), "montajes")?.iter().any(|m| m.punto == "/dm2"), || String::from("quedó un montaje de lo rechazado"))?;
    exigir(ok(c.leer_todo("/dm/leeme.txt"), "leer")? == LEEME_EXT4, || String::from("el volumen montado cambió"))?;
    // Como montaje enlazado sí.
    ok(c.montar_enlazado("/dm2", "/dm", false), "montar enlazado")?;
    exigir(ok(c.leer_todo("/dm2/leeme.txt"), "leer por el enlazado")? == LEEME_EXT4, || String::from("el enlazado no muestra el volumen"))?;
    ok(c.desmontar("/dm2", false), "desmontar el enlazado")?;
    // Desmontado el primero, la imagen se vuelve a montar.
    ok(c.desmontar("/dm", false), "desmontar")?;
    montar_con_escritura(c, "/dm2", &imagen, &OpcionesMontar::default(), "montar tras desmontar")?;
    ok(c.desmontar("/dm2", false), "desmontar")?;
    Ok(dice("rechazó montar dos veces un volumen (la misma imagen y una copia) con Ocupado y dónde está", "bien; enlazado sí"))
}

fn motivos_de_montaje(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    // Solo lectura por el formato: el diario de ext4 está en otro aparato.
    let x = copiar_imagen(inicio, "ext4x.img")?;
    ok(c.crear_directorio("/mx", 0o755), "mkdir /mx")?;
    let m = ok(c.montar_memoria_explicado("/mx", &x, "", &OpcionesMontar::default()), "montar EXT4X.IMG")?;
    detalle.push(format!("motivo: {}", m.resultado.motivo_solo_lectura));
    exigir(m.resultado.solo_lectura && m.resultado.motivo_solo_lectura.contains("diario"), || {
        format!("se esperaba solo lectura por el diario y llegó {:?}", m.resultado)
    })?;
    niega(c.crear("/mx/nuevo", 0o644).map(|_| ()), ErrorArchivos::SoloLectura, "crear en el de solo lectura")?;
    ok(c.desmontar("/mx", false), "desmontar /mx")?;
    // Solo lectura pedida: no hay nada que explicar.
    let e4 = copiar_imagen(inicio, "ext4.img")?;
    let m = ok(c.montar_memoria_explicado("/mx", &e4, "", &OpcionesMontar::solo_lectura()), "montar pidiendo solo lectura")?;
    exigir(m.resultado.solo_lectura && m.resultado.motivo_solo_lectura.is_empty(), || format!("{:?}", m.resultado))?;
    ok(c.desmontar("/mx", false), "desmontar /mx")?;
    // Rechazos con el detalle del formato.
    let danada = copiar_imagen(inicio, "ext4.img")?;
    danada.escribir(1024 + 0x38, &[0, 0]).en("MemoriaEscribir")?;
    let e = match c.montar_memoria("/mx", &danada, "ext4", &OpcionesMontar::default()) {
        Err(e) => e,
        Ok(_) => return Err(Falla::texto("montó un ext4 con la firma del superbloque destruida")),
    };
    let t = format!("{}", e);
    detalle.push(format!("ext4 dañado: {}", t));
    exigir(e.es(ErrorArchivos::Corrupto { texto: "", numero: 0 }) || t.contains("motivo:"), || format!("sin el detalle del formato: {}", t))?;
    exigir(t.contains("firma del superbloque"), || format!("no dice qué estructura falló: {}", t))?;
    let fat = copiar_imagen(inicio, "fat12.img")?;
    for formato in ["ext4", "btrfs", "ntfs"] {
        let e = match c.montar_memoria("/mx", &fat, formato, &OpcionesMontar::default()) {
            Err(e) => e,
            Ok(_) => return Err(Falla::texto(format!("montó una FAT como {}", formato))),
        };
        let t = format!("{}", e);
        detalle.push(format!("FAT como {}: {}", formato, t));
        exigir(t.contains("motivo:"), || format!("{}: el rechazo no trae el motivo del formato: {}", formato, t))?;
    }
    let e = match c.montar_memoria("/mx", &fat, "xfs", &OpcionesMontar::default()) {
        Err(e) => e,
        Ok(_) => return Err(Falla::texto("montó con un formato desconocido")),
    };
    exigir(e.es(ErrorArchivos::NoSoportado) && format!("{}", e).contains("ext4"), || format!("formato desconocido: {}", e))?;
    let ceros = Memoria::crear(1 << 20).en("MemoriaCrear")?;
    let e = match c.montar_memoria("/mx", &ceros, "", &OpcionesMontar::default()) {
        Err(e) => e,
        Ok(_) => return Err(Falla::texto("montó un disco en ceros")),
    };
    exigir(e.es(ErrorArchivos::NoSoportado) && format!("{}", e).contains("ningún formato"), || format!("disco en ceros: {}", e))?;
    Ok(dice("el motivo de solo lectura y los rechazos de ext4, FAT, Btrfs y NTFS llegaron completos a quien montó", "bien"))
}

fn fat_reemplazo(c: &Cliente, inicio: &Inicio, detalle: &mut Vec<String>) -> R {
    let imagen = copiar_imagen(inicio, "fat16.img")?;
    ok(c.crear_directorio("/rep", 0o755), "mkdir /rep")?;
    montar_con_escritura(c, "/rep", &imagen, &OpcionesMontar::default(), "montar FAT16")?;
    ok(c.crear_directorio("/rep/otra", 0o755), "mkdir otra")?;
    // Mismo directorio y entre directorios, con nombres largos y cortos.
    let casos = [("/rep/origen.tmp", "/rep/LEEME.TXT"), ("/rep/Un nombre largo de origen.tmp", "/rep/Documentos con nombre largo/lineas.txt"), ("/rep/otra/x.dat", "/rep/VACIO.DAT")];
    for (i, (origen, destino)) in casos.iter().enumerate() {
        let datos = patron(30 + i as u8, 5000 + i * 3000);
        ok(c.escribir_archivo(origen, &datos, 0o644), "crear el origen")?;
        ok(c.renombrar(origen, destino), "renombrar sobre un existente")?;
        exigir(ok(c.leer_todo(destino), "leer el destino")? == datos, || format!("{}: el destino no tiene los datos del origen", destino))?;
        niega(c.leer_todo(origen), ErrorArchivos::NoExiste, "el origen ya no está")?;
        // Ni dos entradas con lo mismo ni ninguna: el directorio lista el destino una sola vez.
        let (dir, nombre) = destino.rsplit_once('/').unwrap_or(("/", destino));
        let veces = nombres(&ok(c.directorio(dir), "directorio")?).iter().filter(|n| n.eq_ignore_ascii_case(nombre)).count();
        exigir(veces == 1, || format!("{} aparece {} veces en {}", nombre, veces, dir))?;
        detalle.push(format!("{} sobre {}", origen, destino));
    }
    // Directorio sobre directorio vacío; y los errores de tipos.
    ok(c.crear_directorio("/rep/vacio-a", 0o755), "mkdir vacio-a")?;
    ok(c.crear_directorio("/rep/vacio-b", 0o755), "mkdir vacio-b")?;
    ok(c.escribir_archivo("/rep/vacio-a/hijo.txt", b"hijo", 0o644), "crear hijo")?;
    ok(c.renombrar("/rep/vacio-a", "/rep/vacio-b"), "directorio sobre directorio vacío")?;
    exigir(ok(c.leer_todo("/rep/vacio-b/hijo.txt"), "hijo")? == b"hijo", || String::from("el directorio movido perdió su contenido"))?;
    ok(c.crear_directorio("/rep/lleno", 0o755), "mkdir lleno")?;
    ok(c.escribir_archivo("/rep/lleno/algo", b"x", 0o644), "crear algo")?;
    niega(c.renombrar("/rep/vacio-b", "/rep/lleno"), ErrorArchivos::DirectorioNoVacio, "directorio sobre uno con entradas")?;
    ok(c.escribir_archivo("/rep/f.txt", b"f", 0o644), "crear f.txt")?;
    niega(c.renombrar("/rep/f.txt", "/rep/lleno"), ErrorArchivos::EsDirectorio, "archivo sobre directorio")?;
    niega(c.renombrar("/rep/vacio-b", "/rep/f.txt"), ErrorArchivos::NoEsDirectorio, "directorio sobre archivo")?;
    // Todo llega al medio y se ve al volver a montar.
    ok(c.desmontar("/rep", false), "desmontar")?;
    montar_con_escritura(c, "/rep", &imagen, &OpcionesMontar::default(), "montar de nuevo")?;
    exigir(ok(c.leer_todo("/rep/vacio-b/hijo.txt"), "hijo")? == b"hijo", || String::from("tras remontar el directorio movido no está"))?;
    exigir(ok(c.leer_todo("/rep/VACIO.DAT"), "VACIO.DAT")? == patron(32, 11000), || String::from("tras remontar VACIO.DAT no tiene lo reemplazado"))?;
    ok(c.desmontar("/rep", false), "desmontar")?;
    Ok(dice("renombró sobre destinos existentes (archivos y directorios vacíos) sin dejar dos entradas ni ninguna", "bien"))
}
