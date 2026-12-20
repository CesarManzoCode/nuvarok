//! El sistema de archivos FAT (`usuario/fat`) sobre un disco en memoria.
//!
//! `construir.sh` genera con mtools tres imágenes (FAT12, FAT16 y FAT32) con
//! archivos conocidos y las mete al paquete de arranque. Cada imagen se copia
//! del objeto de memoria de solo lectura del paquete a memoria propia y se
//! monta como `DiscoMemoria`: ningún disco ni aparato de almacenamiento real
//! se toca.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use fat::{DiscoMemoria, ErrorFat, Fat, Fecha, TipoFat};
use nv::Inicio;
use nv::tiempo::FechaHora;

use crate::informe::{Falla, Informe, dice, exigir};

type Volumen = Fat<DiscoMemoria<Vec<u8>>>;

/// Lo que `construir.sh` pone en cada imagen.
const LEEME: &[u8] = b"Nuvarok: volumen FAT de prueba.\n";
const LARGO: &[u8] = b"contenido del archivo de nombre largo\n";
const DIR_DOCS: &str = "/Documentos con nombre largo";
const ARCHIVO_LARGO: &str = "/Documentos con nombre largo/Archivo de prueba con un nombre bastante largo.txt";
const LINEAS: &str = "/Documentos con nombre largo/lineas.txt";
const CANTIDAD_LINEAS: usize = 2000;

/// Lo que se crea en la prueba.
const CARPETA: &str = "/Carpeta nueva";
const DATOS: &str = "/Carpeta nueva/Datos con nombre largo y acentos ñandú.bin";
const ARCHIVOS_DE_MAS: usize = 40;

trait ConFat<T> {
    fn fat(self, que: &str) -> Result<T, Falla>;
}

impl<T> ConFat<T> for Result<T, ErrorFat> {
    fn fat(self, que: &str) -> Result<T, Falla> {
        self.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
    }
}

/// Exige que una operación falle con un error dado.
fn espera_error<T>(r: Result<T, ErrorFat>, esperado: ErrorFat, que: &str) -> Result<(), Falla> {
    match r {
        Err(e) if e == esperado => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba «{}» y llegó «{}»", que, esperado, e))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba «{}» y salió bien", que, esperado))),
    }
}

fn reloj() -> Fecha {
    let f = FechaHora::ahora();
    Fecha {
        anio: f.anio.clamp(1980, 2107) as u16,
        mes: f.mes,
        dia: f.dia,
        hora: f.hora,
        minuto: f.minuto,
        segundo: f.segundo,
    }
}

fn lineas() -> Vec<u8> {
    let mut v = Vec::with_capacity(CANTIDAD_LINEAS * 12);
    for i in 0..CANTIDAD_LINEAS {
        v.extend_from_slice(format!("linea {:05}\n", i).as_bytes());
    }
    v
}

fn patron(largo: usize) -> Vec<u8> {
    (0..largo).map(|i| (i.wrapping_mul(31) ^ (i >> 7)) as u8).collect()
}

fn volumen(v: &mut Option<Volumen>) -> Result<&mut Volumen, Falla> {
    v.as_mut().ok_or_else(|| Falla::texto("el volumen no quedó montado en una prueba anterior"))
}

pub fn ejecutar(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("sistema de archivos FAT (disco en memoria)");
    let imagenes = [
        ("fat12.img", TipoFat::Fat12, "PRUEBA12"),
        ("fat16.img", TipoFat::Fat16, "PRUEBA16"),
        ("fat32.img", TipoFat::Fat32, "PRUEBA32"),
    ];
    for (archivo, tipo, etiqueta) in imagenes {
        let t = tipo.nombre();
        let memoria = inicio.programas().find(|(n, _)| *n == archivo).map(|(_, m)| m);
        let mut vol: Option<Volumen> = None;
        let mut libres_al_montar = 0u32;

        informe.probar_con(&format!("{}: montar {}", t, archivo), |detalle| {
            let m = memoria.ok_or_else(|| {
                Falla::con_error(format!("{} no vino en el paquete de arranque", archivo), nv::Error::NoEncontrado)
            })?;
            let tamano = m.tamano().map_err(|e| Falla::con_error("MemoriaTamano", e))? as usize;
            let mut bytes = vec![0u8; tamano - tamano % 512];
            m.leer(0, &mut bytes).map_err(|e| Falla::con_error("MemoriaLeer", e))?;
            let disco = DiscoMemoria::nuevo(bytes, 512)
                .ok_or_else(|| Falla::texto("la imagen no mide un múltiplo de 512 bytes"))?;
            let mut fat = Fat::montar(disco).fat("montar")?;
            fat.poner_reloj(reloj);
            let g = fat.geometria().clone();
            detalle.push(format!(
                "{} sectores de {} bytes, {} por clúster, {} clústeres, {} FAT de {} sectores, raíz {}",
                g.total_sectores,
                g.bytes_sector,
                g.sectores_cluster,
                g.clusteres,
                g.cantidad_fats,
                g.sectores_fat,
                if tipo == TipoFat::Fat32 {
                    format!("en el clúster {}", g.cluster_raiz)
                } else {
                    format!("fija de {} entradas", g.entradas_raiz)
                }
            ));
            exigir(fat.tipo() == tipo, || format!("se montó como {} y la imagen es {}", fat.tipo().nombre(), t))?;
            exigir(fat.etiqueta() == etiqueta, || format!("etiqueta «{}», se esperaba «{}»", fat.etiqueta(), etiqueta))?;
            libres_al_montar = fat.clusteres_libres().fat("contar clústeres libres")?;
            if let Some(n) = fat.libres_segun_fsinfo() {
                detalle.push(format!("FSInfo dice {} libres; la FAT, {}", n, libres_al_montar));
            }
            let r = fat.comprobar().fat("comprobar")?;
            exigir(r.sana(), || format!("el volumen recién hecho no está sano: {:?}", r))?;
            let medido = format!(
                "{} «{}», {} clústeres libres, {} archivos y {} directorios",
                fat.tipo().nombre(),
                fat.etiqueta(),
                libres_al_montar,
                r.archivos,
                r.directorios
            );
            vol = Some(fat);
            Ok(dice("monta la imagen copiada a un disco en memoria", medido))
        });

        informe.probar(&format!("{}: leer los archivos conocidos", t), || {
            let fat = volumen(&mut vol)?;
            let leeme = fat.leer_todo("/LEEME.TXT").fat("leer /LEEME.TXT")?;
            exigir(leeme == LEEME, || format!("LEEME.TXT dice {:?}", String::from_utf8_lossy(&leeme)))?;
            let largo = fat.leer_todo(ARCHIVO_LARGO).fat("leer el archivo de nombre largo")?;
            exigir(largo == LARGO, || format!("el archivo de nombre largo dice {:?}", String::from_utf8_lossy(&largo)))?;
            let esperado = lineas();
            let leido = fat.leer_todo(LINEAS).fat("leer lineas.txt")?;
            exigir(leido == esperado, || format!("lineas.txt: {} bytes leídos, distintos de los {} esperados", leido.len(), esperado.len()))?;
            let mut trozo = [0u8; 100];
            let n = fat.leer(LINEAS, 12_000, &mut trozo).fat("leer lineas.txt desde 12000")?;
            exigir(n == 100 && trozo[..] == esperado[12_000..12_100], || format!("lectura desde 12000: {} bytes distintos", n))?;
            let n = fat.leer(LINEAS, esperado.len() as u64, &mut trozo).fat("leer después del final")?;
            exigir(n == 0, || format!("leer después del final devolvió {} bytes", n))?;
            let vacio = fat.info("/VACIO.DAT").fat("info /VACIO.DAT")?;
            exigir(vacio.tamano == 0 && vacio.primer_cluster == 0, || format!("VACIO.DAT mide {} con clúster {}", vacio.tamano, vacio.primer_cluster))?;
            espera_error(fat.leer_todo("/no-existe.txt"), ErrorFat::NoEncontrado, "leer lo que no existe")?;
            espera_error(fat.leer_todo(DIR_DOCS), ErrorFat::EsDirectorio, "leer un directorio")?;
            Ok(dice(
                "LEEME.TXT, el de nombre largo, lineas.txt entero y desde la mitad, VACIO.DAT",
                format!("{} bytes de lineas.txt iguales", leido.len()),
            ))
        });

        informe.probar_con(&format!("{}: listar directorios", t), |detalle| {
            let fat = volumen(&mut vol)?;
            let raiz = fat.listar("/").fat("listar /")?;
            let docs = fat.listar(DIR_DOCS).fat("listar los documentos")?;
            for e in raiz.iter().chain(docs.iter()) {
                detalle.push(format!(
                    "{}{} ({}) {} bytes, modificado {}",
                    e.nombre,
                    if e.es_directorio() { "/" } else { "" },
                    e.nombre_corto,
                    e.tamano,
                    e.modificado
                ));
            }
            let tiene = |l: &[fat::Entrada], n: &str, dir: bool| l.iter().any(|e| e.nombre == n && e.es_directorio() == dir);
            exigir(tiene(&raiz, "LEEME.TXT", false), || String::from("falta LEEME.TXT en la raíz"))?;
            exigir(tiene(&raiz, "VACIO.DAT", false), || String::from("falta VACIO.DAT en la raíz"))?;
            exigir(tiene(&raiz, "Documentos con nombre largo", true), || String::from("falta el directorio de nombre largo"))?;
            exigir(tiene(&docs, "Archivo de prueba con un nombre bastante largo.txt", false), || String::from("falta el archivo de nombre largo"))?;
            exigir(docs.iter().any(|e| e.nombre.eq_ignore_ascii_case("lineas.txt")), || String::from("falta lineas.txt"))?;
            let corto = docs
                .iter()
                .find(|e| e.nombre.starts_with("Archivo de prueba"))
                .map(|e| e.nombre_corto.clone())
                .unwrap_or_default();
            // También se llega por el nombre corto.
            let por_corto = fat.leer_todo(&format!("{}/{}", DIR_DOCS, corto)).fat("leer por el nombre corto")?;
            exigir(por_corto == LARGO, || format!("por el nombre corto {} se leyó otra cosa", corto))?;
            espera_error(fat.listar("/LEEME.TXT"), ErrorFat::NoEsDirectorio, "listar un archivo")?;
            Ok(dice(
                "la raíz y el directorio de nombre largo",
                format!("{} y {} entradas; nombre corto del largo: {}", raiz.len(), docs.len(), corto),
            ))
        });

        informe.probar_con(&format!("{}: crear y escribir", t), |detalle| {
            let fat = volumen(&mut vol)?;
            fat.crear_directorio(CARPETA).fat("crear el directorio")?;
            espera_error(fat.crear_directorio(CARPETA), ErrorFat::YaExiste, "crear otra vez el directorio")?;
            espera_error(fat.crear_archivo("/a:b.txt"), ErrorFat::NombreInvalido, "crear con «:»")?;
            let datos = patron(40_000);
            fat.escribir_todo(DATOS, &datos).fat("escribir 40000 bytes")?;
            let mut esperado = datos.clone();
            exigir(fat.leer_todo(DATOS).fat("leer lo escrito")? == esperado, || String::from("lo leído no es lo escrito"))?;
            // Sobrescribir en medio, cruzando un límite de sector.
            fat.escribir(DATOS, 500, b"SOBRESCRITO EN MEDIO").fat("sobrescribir en 500")?;
            esperado[500..520].copy_from_slice(b"SOBRESCRITO EN MEDIO");
            // Escribir más allá del final deja ceros en el hueco.
            fat.escribir(DATOS, 45_000, b"FINAL").fat("escribir en 45000")?;
            esperado.resize(45_000, 0);
            esperado.extend_from_slice(b"FINAL");
            let leido = fat.leer_todo(DATOS).fat("leer después de sobrescribir")?;
            exigir(leido == esperado, || format!("tras sobrescribir y alargar: {} bytes, distintos de lo esperado", leido.len()))?;
            fat.truncar(DATOS, 1000).fat("truncar a 1000")?;
            fat.truncar(DATOS, 3000).fat("alargar a 3000")?;
            esperado.truncate(1000);
            esperado.resize(3000, 0);
            let leido = fat.leer_todo(DATOS).fat("leer después de truncar")?;
            exigir(leido == esperado, || String::from("tras truncar a 1000 y alargar a 3000 no quedaron ceros"))?;
            // Muchos nombres largos: el directorio tiene que crecer.
            for i in 0..ARCHIVOS_DE_MAS {
                let ruta = format!("{}/archivo número {:02} con nombre largo.txt", CARPETA, i);
                fat.escribir_todo(&ruta, ruta.as_bytes()).fat("crear los archivos de más")?;
            }
            let lista = fat.listar(CARPETA).fat("listar la carpeta nueva")?;
            exigir(lista.len() == ARCHIVOS_DE_MAS + 1, || format!("la carpeta tiene {} entradas, se esperaban {}", lista.len(), ARCHIVOS_DE_MAS + 1))?;
            let cortos: BTreeSet<String> = lista.iter().map(|e| e.nombre_corto.clone()).collect();
            exigir(cortos.len() == lista.len(), || String::from("hay nombres cortos repetidos"))?;
            // Se encuentran sin distinguir mayúsculas, también las acentuadas.
            for i in [0usize, ARCHIVOS_DE_MAS - 1] {
                let original = format!("{}/archivo número {:02} con nombre largo.txt", CARPETA, i);
                let mayusculas = format!("/CARPETA NUEVA/ARCHIVO NÚMERO {:02} CON NOMBRE LARGO.TXT", i);
                let leido = fat.leer_todo(&mayusculas).fat("leer en mayúsculas")?;
                exigir(leido == original.as_bytes(), || format!("{} no tiene lo escrito", mayusculas))?;
            }
            let info = fat.info(DATOS).fat("info de los datos")?;
            detalle.push(format!("{} ({}) modificado {}", info.nombre, info.nombre_corto, info.modificado));
            if let Some(e) = lista.iter().find(|e| e.nombre.contains("39")) {
                detalle.push(format!("{} → {}", e.nombre, e.nombre_corto));
            }
            Ok(dice(
                "directorio, 40000 bytes, sobrescritura, hueco con ceros, truncado y 40 nombres largos",
                format!("{} entradas en la carpeta, {} libres", lista.len(), fat.clusteres_libres().fat("libres")?),
            ))
        });

        informe.probar(&format!("{}: renombrar y mover", t), || {
            let fat = volumen(&mut vol)?;
            // Solo cambian las mayúsculas: queda la misma entrada.
            fat.renombrar("/LEEME.TXT", "/leeme.txt").fat("renombrar LEEME.TXT a minúsculas")?;
            let raiz = fat.listar("/").fat("listar /")?;
            exigir(raiz.iter().any(|e| e.nombre == "leeme.txt"), || String::from("no aparece «leeme.txt»"))?;
            exigir(fat.leer_todo("/leeme.txt").fat("leer leeme.txt")? == LEEME, || String::from("leeme.txt cambió de contenido"))?;
            // Archivo a otro directorio con otro nombre.
            let movido = "/Carpeta nueva/movido desde documentos.txt";
            fat.renombrar(ARCHIVO_LARGO, movido).fat("mover el archivo de nombre largo")?;
            exigir(!fat.existe(ARCHIVO_LARGO).fat("existe")?, || String::from("el archivo sigue en su lugar de antes"))?;
            exigir(fat.leer_todo(movido).fat("leer el movido")? == LARGO, || String::from("el movido cambió de contenido"))?;
            espera_error(fat.renombrar(movido, DATOS), ErrorFat::YaExiste, "renombrar sobre uno que existe")?;
            // Directorio dentro de otro: su `..` debe apuntar al padre nuevo.
            let destino = "/Documentos con nombre largo/Carpeta movida";
            fat.renombrar(CARPETA, destino).fat("mover la carpeta")?;
            exigir(!fat.existe(CARPETA).fat("existe")?, || String::from("la carpeta sigue en la raíz"))?;
            let adentro = fat.listar(destino).fat("listar la carpeta movida")?;
            exigir(adentro.len() == ARCHIVOS_DE_MAS + 2, || format!("la carpeta movida tiene {} entradas", adentro.len()))?;
            espera_error(
                fat.renombrar(DIR_DOCS, "/Documentos con nombre largo/Carpeta movida/adentro"),
                ErrorFat::DentroDeSiMismo,
                "mover un directorio dentro de sí",
            )?;
            let r = fat.comprobar().fat("comprobar")?;
            exigir(r.sana(), || format!("después de mover: {:?}", r))?;
            Ok(dice(
                "cambio de mayúsculas, archivo y directorio a otro directorio",
                format!("{} entradas en la carpeta movida; volumen sano", adentro.len()),
            ))
        });

        informe.probar(&format!("{}: borrar", t), || {
            let fat = volumen(&mut vol)?;
            let carpeta = "/Documentos con nombre largo/Carpeta movida";
            espera_error(fat.borrar(carpeta), ErrorFat::DirectorioNoVacio, "borrar un directorio con archivos")?;
            espera_error(fat.borrar("/"), ErrorFat::NombreInvalido, "borrar la raíz")?;
            let antes = fat.clusteres_libres().fat("libres")?;
            let lista = fat.listar(carpeta).fat("listar la carpeta movida")?;
            for e in &lista {
                fat.borrar(&format!("{}/{}", carpeta, e.nombre)).fat("borrar un archivo")?;
            }
            fat.borrar(carpeta).fat("borrar la carpeta vacía")?;
            fat.borrar("/VACIO.DAT").fat("borrar VACIO.DAT")?;
            exigir(!fat.existe(carpeta).fat("existe")?, || String::from("la carpeta sigue"))?;
            exigir(!fat.existe("/VACIO.DAT").fat("existe")?, || String::from("VACIO.DAT sigue"))?;
            let despues = fat.clusteres_libres().fat("libres")?;
            let r = fat.comprobar().fat("comprobar")?;
            exigir(r.sana(), || format!("después de borrar: {:?}", r))?;
            exigir(r.clusteres_libres == despues, || format!("la cuenta llevada dice {} libres y la FAT {}", despues, r.clusteres_libres))?;
            exigir(despues > antes, || String::from("borrar no devolvió clústeres"))?;
            Ok(dice(
                format!("{} archivos, la carpeta y VACIO.DAT", lista.len()),
                format!("libres {} → {} (al montar {}); volumen sano", antes, despues, libres_al_montar),
            ))
        });

        informe.probar_con(&format!("{}: volver a montar", t), |detalle| {
            let fat = vol.take().ok_or_else(|| Falla::texto("el volumen no quedó montado"))?;
            let g = fat.geometria().clone();
            let disco = fat.desmontar().fat("desmontar")?;
            detalle.push(format!("{} bloques leídos y {} escritos", disco.bloques_leidos, disco.bloques_escritos));
            let bytes = disco.en_datos();
            // Las copias de la FAT deben ser iguales.
            let largo_fat = g.sectores_fat as usize * g.bytes_sector as usize;
            let inicio_fat = g.sectores_reservados as usize * g.bytes_sector as usize;
            for copia in 1..g.cantidad_fats as usize {
                let otra = inicio_fat + copia * largo_fat;
                exigir(bytes[inicio_fat..inicio_fat + largo_fat] == bytes[otra..otra + largo_fat], || {
                    format!("la copia {} de la FAT difiere de la primera", copia)
                })?;
            }
            let disco = DiscoMemoria::nuevo(bytes, 512).ok_or_else(|| Falla::texto("disco"))?;
            let mut fat = Fat::montar(disco).fat("montar otra vez")?;
            let movido = fat.leer_todo("/leeme.txt").fat("leer leeme.txt")?;
            exigir(movido == LEEME, || String::from("leeme.txt no sobrevivió"))?;
            exigir(!fat.existe("/VACIO.DAT").fat("existe")?, || String::from("VACIO.DAT volvió"))?;
            let libres = fat.clusteres_libres().fat("libres")?;
            if let Some(n) = fat.libres_segun_fsinfo() {
                exigir(n == libres, || format!("FSInfo dice {} libres y la FAT {}", n, libres))?;
            }
            let r = fat.comprobar().fat("comprobar")?;
            exigir(r.sana(), || format!("al volver a montar: {:?}", r))?;
            // El mismo contenido sobre un disco de solo lectura: se lee, no se escribe.
            let bytes = fat.desmontar().fat("desmontar")?.en_datos();
            let disco = DiscoMemoria::nuevo_solo_lectura(bytes, 512).ok_or_else(|| Falla::texto("disco"))?;
            let mut fat = Fat::montar(disco).fat("montar de solo lectura")?;
            exigir(fat.leer_todo(LINEAS).fat("leer de solo lectura")? == lineas(), || String::from("lineas.txt cambió"))?;
            espera_error(fat.escribir_todo("/nuevo.txt", b"x"), ErrorFat::SoloLectura, "escribir en solo lectura")?;
            Ok(dice(
                "desmonta, compara las copias de la FAT, vuelve a montar y monta de solo lectura",
                format!("{} libres{}; volumen sano", libres, if fat.libres_segun_fsinfo().is_some() { " (FSInfo igual)" } else { "" }),
            ))
        });
    }
}
