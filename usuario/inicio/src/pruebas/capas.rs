//! Servicio de capas de bloques: lanza `CAPAS.ELF` y arma, en la zona propia de
//! la partición NUVAROK-PRUEBAS de la USB de arranque (`zona_usb`), la pila
//! FAT sobre cifrado sobre volumen lógico sobre RAID1 de dos mitades de la
//! zona. Escribe, cierra todo en orden, vuelve a armar y relee.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Inicio;
use biblioteca as nv;
use capas::{Cliente, ErrorCapas, OpcionesCifrado, clase, contenido, nivel};
use comun::bloques::AparatoBloques;
use fat::Fat;
use nv::hilo;
use nv::interfaz::{TipoRecurso, papel, senales};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error};

use super::usb::Prueba as Usb;
use crate::apoyo::esperar_senal;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::zona_usb::{Uso, ZonaUsb};

const PROGRAMA: &str = "capas.elf";
const CLAVE: &[u8] = b"clave de la prueba de capas";
const ARCHIVO: &str = "/capas.bin";
const BYTES_ARCHIVO: usize = 200 * 1024;
/// Extensiones chicas y datos del cifrado cerca del principio: la zona mide 24 MiB.
const EXTENSION_KIB: u32 = 1024;
const BYTES_VOLUMEN: u64 = 6 << 20;
/// Tamaño virtual del volumen delgado: más que los datos de su depósito.
const BYTES_DELGADO: u64 = 4 << 20;
const CIFRADO: OpcionesCifrado = OpcionesCifrado { sector: 512, memoria_kib: 256, pasadas: 2, carriles: 1, datos_kib: 2048 };

struct Mundo<'a> {
    lanzado: Lanzado,
    capas: Cliente,
    usb: &'a Usb,
    zona: ZonaUsb,
    bases: [u32; 2],
    /// `fat12.img` del paquete de arranque.
    imagen_fat: Vec<u8>,
    conjunto: u32,
    grupo: u32,
    volumen: u32,
    cifrado: u32,
}

fn ok<T>(r: Result<T, ErrorCapas>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

/// Exige que la operación falle con ese error.
fn niega<T>(r: Result<T, ErrorCapas>, esperado: Error, que: &str) -> Result<String, Falla> {
    match r {
        Err(e) if e.error == esperado => Ok(e.texto),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba {:?} y llegó {}", que, esperado, e))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba {:?} y salió bien", que, esperado))),
    }
}

fn contenido_de_prueba() -> Vec<u8> {
    (0..BYTES_ARCHIVO).map(|i| (i * 31 + i / 4093) as u8).collect()
}

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio, usb: Option<&Usb>, zona: Option<&ZonaUsb>) {
    informe.seccion("capas de bloques (cifrado, RAID y volúmenes en la zona propia de la USB)");
    let mut mundo: Option<Mundo> = None;
    informe.probar("Lanzar capas y agregar como bases dos mitades de la zona de la USB", || {
        let (Some(usb), Some(zona)) = (usb, zona) else {
            return Err(Falla::texto("sin USB o sin la zona de pruebas"));
        };
        lanzar_y_agregar(ctx, inicio, usb, *zona, &mut mundo)
    });
    let Some(mut m) = mundo else { return };
    informe.probar_con("Bases: solo lectura sin pedir escritura, y ni repetidas ni pisadas", |d| negativas_de_bases(&m, d));
    informe.probar_con("RAID1 sobre las dos bases y su sincronización a ratos, atendiendo pedidos", |d| conjunto(&mut m, d));
    informe.probar_con("Grupo y volumen sobre el conjunto, y cifrado sobre el volumen", |d| pila(&mut m, d));
    informe.probar_con("FAT sobre el cifrado por disco::Cliente: escribir y releer", |d| escribir(&m, d));
    informe.probar_con("Negativas: base en uso, cerrar lo de abajo primero y conexión de solo lectura", |d| negativas(&m, d));
    informe.probar_con("Depósito de reserva delgada y un volumen delgado dentro, con lo que queda del grupo", |d| delgado(&m, d));
    informe.probar_con("Cerrar todo de arriba abajo, volver a armar y releer lo escrito", |d| volver_a_abrir(&mut m, d));
    informe.probar_con("Clave incorrecta: no abre y el error no la repite", |d| clave_incorrecta(&mut m, d));
    informe.probar("Apagar capas: cierra todo y el proceso termina con 0", || {
        ok(m.capas.apagar(), "APAGAR")?;
        esperar_senal(&m.lanzado.proceso, senales::TERMINADO, 5_000).en("esperar a que termine")?;
        let codigo = m.lanzado.proceso.codigo_salida().en("leer el código de salida")?;
        exigir(codigo == 0, || format!("terminó con {}", codigo))?;
        Ok(dice("cerró y salió", "código 0"))
    });
    let _ = m.lanzado.proceso.terminar(0);
}

fn lanzar_y_agregar<'a>(ctx: &Ctx, inicio: &Inicio, usb: &'a Usb, zona: ZonaUsb, salida: &mut Option<Mundo<'a>>) -> R {
    let p = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre == PROGRAMA)
        .ok_or_else(|| Falla::con_error("el paquete de arranque no trae «capas.elf»", Error::NoEncontrado))?;
    let largo = p.memoria.tamano().en("MemoriaTamano")?;
    let archivo = Archivo { nombre: PROGRAMA, memoria: &p.memoria, desplazamiento: 0, largo };
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let energia = ctx.raiz()?.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
    let entregas = vec![
        Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(capas::NOMBRE_CANAL) },
        Entrega {
            manija: energia.en_manija(),
            papel: papel::RECURSO,
            indice: TipoRecurso::Energia as u32,
            nombre: String::from(nv::energia::NOMBRE_ENTREGA),
        },
    ];
    let lanzado = lanzar(ctx.grupo()?, "capas", &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar capas: {}: {}", f.paso, f.detalle), f.error))?;
    let capas = Cliente::nuevo(nuestro);
    let (desde, cantidad) = zona.rango(Uso::Capas);
    let mitad = cantidad / 2;
    // La zona no trae contenido conocido: se borran los primeros MiB de cada
    // mitad para que no quede la firma de una corrida anterior.
    for i in 0..2u64 {
        let mut z = usb::BloquesUsb::nuevo(usb.cliente(), zona.id, zona.tamano_bloque, desde + i * mitad, mitad, false);
        let ceros = vec![0u8; 64 * 1024];
        for k in 0..64u64 {
            z.escribir(k * (ceros.len() / zona.tamano_bloque as usize) as u64, &ceros)
                .map_err(|e| Falla::texto(format!("borrar el principio de la mitad {}: {:?} {:?}", i, e, z.ultimo_error())))?;
        }
    }
    let imagen = inicio
        .programas()
        .find(|(n, _)| *n == "fat12.img")
        .map(|(_, memoria)| memoria)
        .ok_or_else(|| Falla::con_error("el paquete de arranque no trae «fat12.img»", Error::NoEncontrado))?;
    let tamano = imagen.tamano().en("MemoriaTamano")? as usize;
    let mut imagen_fat = vec![0u8; tamano - tamano % 512];
    imagen.leer(0, &mut imagen_fat).en("MemoriaLeer")?;
    let base = |i: u64| {
        ok(capas.agregar_usb(usb.cliente(), zona.id, zona.tamano_bloque, desde + i * mitad, mitad, true), "AGREGAR_BASE (usb)")
    };
    let bases = [base(0)?, base(1)?];
    let medido = format!("nodos {:?}, {} MiB cada uno", bases, (mitad * u64::from(zona.tamano_bloque)) >> 20);
    *salida = Some(Mundo { lanzado, capas, usb, zona, bases, imagen_fat, conjunto: 0, grupo: 0, volumen: 0, cifrado: 0 });
    Ok(dice("lanzó capas y le dio dos conexiones con usb", medido))
}

fn negativas_de_bases(m: &Mundo, detalle: &mut Vec<String>) -> R {
    let (desde, cantidad) = m.zona.rango(Uso::Capas);
    let t = m.zona.tamano_bloque;
    detalle.push(niega(
        m.capas.agregar_usb(m.usb.cliente(), m.zona.id, t, desde, cantidad, true),
        Error::Ocupado,
        "agregar un rango que pisa a las bases",
    )?);
    // Una base de memoria sin pedir escritura.
    let memoria = nv::Memoria::crear(1 << 20).en("MemoriaCrear")?;
    let n = ok(m.capas.agregar_memoria(&memoria, 512, false), "AGREGAR_BASE (memoria)")?;
    let disco = ok(m.capas.como_disco(false), "CONECTAR")?;
    let r = disco.escribir(disco::Objetivo::disco(n), 0, &[1u8; 512], false);
    exigir(r.is_err(), || String::from("escribió en una base agregada sin escritura"))?;
    detalle.push(format!("escribir en ella: {:?}", r));
    detalle.push(niega(m.capas.cifrado_formatear(n, CLAVE, &CIFRADO), Error::SinDerechos, "formatear sobre ella")?);
    ok(m.capas.cerrar(n), "quitar la base de memoria")?;
    Ok(dice("rechazó lo pisado y lo que escribía en una base de solo lectura", "como debe"))
}

/// Espera a que el trabajo a ratos del nodo termine.
fn esperar_avance(m: &Mundo, nodo: u32, detalle: &mut Vec<String>) -> Result<(), Falla> {
    let inicio = Instante::ahora();
    let limite = inicio.mas(Duracion::desde_s(40));
    let mut consultas = 0u32;
    loop {
        let a = ok(m.capas.avance(nodo), "AVANCE")?;
        consultas += 1;
        if a.terminado {
            detalle.push(format!("terminó ({} de {}) tras {} consultas atendidas", a.hecho, a.total, consultas));
            return Ok(());
        }
        exigir(!limite.vencido(), || format!("sigue en {} de {} tras 40 s", a.hecho, a.total))?;
        hilo::dormir(Duracion::desde_ms(100));
    }
}

fn conjunto(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    m.conjunto = ok(m.capas.raid_crear("capas", nivel::RAID1, 0, &m.bases, &[]), "RAID_CREAR")?;
    esperar_avance(m, m.conjunto, detalle)?;
    let (que, texto) = ok(m.capas.reconocer(m.bases[0]), "RECONOCER la base")?;
    exigir(que == contenido::MIEMBRO_RAID, || format!("la base se reconoce como {}: {}", que, texto))?;
    detalle.push(texto);
    Ok(dice("creó un RAID1 y lo sincronizó", format!("nodo {}", m.conjunto)))
}

fn pila(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    m.grupo = ok(m.capas.grupo_crear("capas", EXTENSION_KIB, &[m.conjunto]), "GRUPO_CREAR")?;
    ok(m.capas.volumen_crear(m.grupo, "datos", BYTES_VOLUMEN, capas::TipoVolumen::Lineal), "VOLUMEN_CREAR")?;
    m.volumen = ok(m.capas.volumen_abrir(m.grupo, "datos", false), "VOLUMEN_ABRIR")?;
    ok(m.capas.cifrado_formatear(m.volumen, CLAVE, &CIFRADO), "CIFRADO_FORMATEAR")?;
    m.cifrado = ok(m.capas.cifrado_abrir(m.volumen, CLAVE, false), "CIFRADO_ABRIR")?;
    for e in ok(m.capas.arbol(), "ARBOL")? {
        detalle.push(format!("{} {} «{}» sobre {:?}, {} KiB", e.id, clase::nombre(e.clase), e.nombre, e.abajo, e.bytes >> 10));
    }
    Ok(dice("armó cifrado sobre volumen sobre RAID1", format!("cifrado en el nodo {}", m.cifrado)))
}

/// Copia `fat12.img` al nodo cifrado y le escribe un archivo.
fn escribir(m: &Mundo, detalle: &mut Vec<String>) -> R {
    let disco = ok(m.capas.como_disco(false), "CONECTAR")?;
    let lista = disco.listar().en("LISTAR")?;
    exigir(lista.len() == 1 && lista[0].indice == m.cifrado, || {
        format!("debía ofrecerse solo el nodo {}: se ofrecen {:?}", m.cifrado, lista.iter().map(|d| d.indice).collect::<Vec<_>>())
    })?;
    detalle.push(format!("LISTAR ofrece solo «{}» de {} bytes", lista[0].modelo(), lista[0].bytes()));
    let objetivo = disco::Objetivo::disco(m.cifrado);
    // La imagen la pone la prueba: la zona no trae nada conocido.
    let imagen = m.imagen_fat.as_slice();
    disco.escribir(objetivo, 0, imagen, false).en("copiar la imagen FAT")?;
    let bloques = disco.bloques(objetivo).en("abrir como aparato")?;
    let mut fat = Fat::montar(bloques).map_err(|e| Falla::texto(format!("montar la FAT: {}", e)))?;
    let datos = contenido_de_prueba();
    fat.crear_archivo(ARCHIVO).map_err(|e| Falla::texto(format!("crear: {}", e)))?;
    fat.escribir_todo(ARCHIVO, &datos).map_err(|e| Falla::texto(format!("escribir: {}", e)))?;
    fat.desmontar().map_err(|e| Falla::texto(format!("desmontar: {}", e)))?;
    disco.vaciar(m.cifrado).en("VACIAR")?;
    releer(&disco, m.cifrado)?;
    Ok(dice("escribió un archivo en la FAT y lo releyó", format!("{} KiB", BYTES_ARCHIVO >> 10)))
}

fn releer(disco: &disco::Cliente, nodo: u32) -> Result<(), Falla> {
    let bloques = disco.bloques(disco::Objetivo::disco(nodo)).en("abrir como aparato")?;
    let mut fat = Fat::montar(bloques).map_err(|e| Falla::texto(format!("montar la FAT: {}", e)))?;
    let leido = fat.leer_todo(ARCHIVO).map_err(|e| Falla::texto(format!("leer: {}", e)))?;
    exigir(leido == contenido_de_prueba(), || format!("se leyeron {} bytes distintos de lo escrito", leido.len()))
}

fn negativas(m: &Mundo, detalle: &mut Vec<String>) -> R {
    detalle.push(niega(m.capas.grupo_crear("otro", EXTENSION_KIB, &[m.conjunto]), Error::Ocupado, "usar el conjunto en uso")?);
    detalle.push(niega(m.capas.cifrado_abrir(m.volumen, CLAVE, false), Error::Ocupado, "abrir dos veces el cifrado")?);
    for (nodo, que) in [(m.bases[0], "la base"), (m.conjunto, "el conjunto"), (m.grupo, "el grupo"), (m.volumen, "el volumen")] {
        detalle.push(niega(m.capas.cerrar(nodo), Error::Ocupado, &format!("cerrar {} con algo encima", que))?);
    }
    let lectura = ok(m.capas.conectar(true), "CONECTAR de solo lectura")?;
    detalle.push(niega(lectura.cerrar(m.cifrado), Error::SinDerechos, "cerrar por una conexión de solo lectura")?);
    let disco = ok(m.capas.como_disco(true), "CONECTAR de solo lectura")?;
    let objetivo = disco::Objetivo::disco(m.cifrado);
    let mut sector = [0u8; 512];
    disco.leer(objetivo, 0, &mut sector).en("leer por la de solo lectura")?;
    let r = disco.escribir(objetivo, 0, &sector, false);
    exigir(r == Err(Error::SinDerechos), || format!("escribir por solo lectura dio {:?}", r))?;
    exigir(disco.conectar(false).is_err(), || String::from("una conexión de solo lectura abrió una que escribe"))?;
    let r = disco.leer(disco::Objetivo::disco(m.volumen), 0, &mut sector);
    // Un nodo con algo encima no se ofrece: el cliente no lo ve en `LISTAR`.
    exigir(r == Err(Error::NoEncontrado), || format!("leer un nodo en uso dio {:?}", r))?;
    Ok(dice("rechazó todo lo que debía", "base en uso, orden de cierre y solo lectura"))
}

/// Lo que se escribe en el volumen delgado.
fn contenido_delgado() -> Vec<u8> {
    (0..128 * 1024).map(|i| (i * 7 + i / 509) as u8).collect()
}

/// Abre el volumen delgado, lo escribe si toca, comprueba lo que tiene y lo cierra.
fn en_delgado(m: &Mundo, escribir: bool) -> Result<(), Falla> {
    let nodo = ok(m.capas.volumen_abrir(m.grupo, "delgado", false), "VOLUMEN_ABRIR del delgado")?;
    let disco = ok(m.capas.como_disco(false), "CONECTAR")?;
    let objetivo = disco::Objetivo::disco(nodo);
    // Lejos del principio: cae en bloques que la reserva tiene que entregar.
    let lba = (2 << 20) / 512;
    let datos = contenido_delgado();
    if escribir {
        disco.escribir(objetivo, lba, &datos, false).en("escribir en el delgado")?;
        disco.vaciar(nodo).en("VACIAR el delgado")?;
    }
    let mut leido = vec![0u8; datos.len()];
    disco.leer(objetivo, lba, &mut leido).en("leer el delgado")?;
    exigir(leido == datos, || String::from("lo leído del volumen delgado no es lo escrito"))?;
    ok(m.capas.cerrar(nodo), "cerrar el delgado")
}

fn delgado(m: &Mundo, detalle: &mut Vec<String>) -> R {
    let deposito = capas::TipoVolumen::Deposito { bytes_bloque: 64 << 10 };
    ok(m.capas.volumen_crear(m.grupo, "reserva", 1 << 20, deposito), "crear el depósito")?;
    let tipo = capas::TipoVolumen::DelgadoEn { deposito: String::from("reserva") };
    ok(m.capas.volumen_crear(m.grupo, "delgado", BYTES_DELGADO, tipo), "crear el volumen delgado")?;
    en_delgado(m, true)?;
    detalle.push(niega(m.capas.volumen_borrar(m.grupo, "reserva"), Error::EstadoIncorrecto, "borrar el depósito con un volumen")?);
    Ok(dice("creó un depósito de 1 MiB y un volumen delgado de 4 MiB", "128 KiB escritos y releídos"))
}

fn cerrar_pila(m: &Mundo) -> Result<(), Falla> {
    for (nodo, que) in [
        (m.cifrado, "cifrado"),
        (m.volumen, "volumen"),
        (m.grupo, "grupo"),
        (m.conjunto, "conjunto"),
    ] {
        ok(m.capas.cerrar(nodo), &format!("cerrar el {}", que))?;
    }
    Ok(())
}

fn volver_a_abrir(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    cerrar_pila(m)?;
    let arbol = ok(m.capas.arbol(), "ARBOL")?;
    exigir(arbol.len() == 2 && arbol.iter().all(|e| e.encima.is_empty()), || format!("quedaron {} nodos", arbol.len()))?;
    m.conjunto = ok(m.capas.raid_armar(&m.bases, false, false), "RAID_ARMAR")?;
    esperar_avance(m, m.conjunto, detalle)?;
    let (que, texto) = ok(m.capas.reconocer(m.conjunto), "RECONOCER el conjunto")?;
    exigir(que == contenido::FISICO_LVM, || format!("el conjunto se reconoce como {}: {}", que, texto))?;
    m.grupo = ok(m.capas.grupo_abrir(&[m.conjunto], false, false), "GRUPO_ABRIR")?;
    m.volumen = ok(m.capas.volumen_abrir(m.grupo, "datos", false), "VOLUMEN_ABRIR")?;
    let (que, texto) = ok(m.capas.reconocer(m.volumen), "RECONOCER el volumen")?;
    exigir(que == contenido::CIFRADO, || format!("el volumen se reconoce como {}: {}", que, texto))?;
    m.cifrado = ok(m.capas.cifrado_abrir(m.volumen, CLAVE, false), "CIFRADO_ABRIR")?;
    let disco = ok(m.capas.como_disco(true), "CONECTAR")?;
    releer(&disco, m.cifrado)?;
    en_delgado(m, false)?;
    Ok(dice("cerró las cuatro capas, las volvió a armar y releyó", "el archivo es el mismo"))
}

fn clave_incorrecta(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    ok(m.capas.cerrar(m.cifrado), "cerrar el cifrado")?;
    let mala = "clave que no es ñ4581";
    let texto = match m.capas.cifrado_abrir(m.volumen, mala.as_bytes(), false) {
        Ok(_) => return Err(Falla::texto("abrió con una clave incorrecta")),
        Err(e) => e.texto,
    };
    exigir(!texto.contains(mala), || String::from("el error repite la clave"))?;
    detalle.push(texto);
    m.cifrado = ok(m.capas.cifrado_abrir(m.volumen, CLAVE, false), "CIFRADO_ABRIR con la buena")?;
    Ok(dice("rechazó la clave incorrecta y abrió con la buena", "el volumen quedó libre tras el fallo"))
}
