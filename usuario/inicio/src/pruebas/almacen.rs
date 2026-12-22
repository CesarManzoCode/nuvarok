//! Lo que la instalación pide al almacenamiento: formatear ext4, escribir la
//! tabla GPT y montar un tramo de un disco USB por el servicio `archivos`.
//!
//! El formato y la GPT se prueban sobre discos en memoria (dispersos: solo
//! ocupa lo que no es cero). El montaje usa la zona `Uso::Capas` de la
//! partición de pruebas de la USB, y nada más.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use archivos::protocolo::ErrorServicio;
use archivos::{Cliente, OpcionesMontar};
use biblioteca as nv;
use comun::archivos::{Credencial, ErrorArchivos, NodoNuevo, OpcionesMontaje, Permisos, SistemaArchivos, TipoNodo};
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use disco::gpt::{self, TablaGpt, guid_a_texto, guid_de_texto};
use nv::interfaz::{TipoRecurso, papel};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::Instante;
use nv::{Canal, Inicio};

use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::pruebas::usb::Prueba as Usb;
use crate::zona_usb::{Uso, ZonaUsb};

const TROZO: usize = 4096;
const HORA: i64 = 1_800_000_000;

/// Un disco en memoria del que solo se guardan los trozos con algo.
#[derive(Clone)]
struct Disperso {
    tamano: usize,
    bloques: u64,
    trozos: BTreeMap<u64, Box<[u8; TROZO]>>,
    bytes_escritos: u64,
}

impl Disperso {
    fn nuevo(bytes: u64, tamano: usize) -> Disperso {
        Disperso { tamano, bloques: bytes / tamano as u64, trozos: BTreeMap::new(), bytes_escritos: 0 }
    }

    /// Llena de basura el primer MiB, como si hubiera habido otra cosa.
    fn ensuciar(&mut self) {
        for k in 0..(1 << 20) / TROZO as u64 {
            self.trozos.insert(k, Box::new([0xA5; TROZO]));
        }
    }
}

impl AparatoBloques for Disperso {
    fn tamano_bloque(&self) -> usize {
        self.tamano
    }

    fn cantidad_bloques(&self) -> u64 {
        self.bloques
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.tamano, self.bloques, bloque, destino.len())?;
        let mut pos = bloque * self.tamano as u64;
        let mut hecho = 0;
        while hecho < destino.len() {
            let dentro = (pos % TROZO as u64) as usize;
            let n = (TROZO - dentro).min(destino.len() - hecho);
            match self.trozos.get(&(pos / TROZO as u64)) {
                Some(t) => destino[hecho..hecho + n].copy_from_slice(&t[dentro..dentro + n]),
                None => destino[hecho..hecho + n].fill(0),
            }
            hecho += n;
            pos += n as u64;
        }
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.tamano, self.bloques, bloque, origen.len())?;
        self.bytes_escritos += origen.len() as u64;
        let mut pos = bloque * self.tamano as u64;
        let mut hecho = 0;
        while hecho < origen.len() {
            let dentro = (pos % TROZO as u64) as usize;
            let n = (TROZO - dentro).min(origen.len() - hecho);
            let parte = &origen[hecho..hecho + n];
            let k = pos / TROZO as u64;
            match self.trozos.get_mut(&k) {
                Some(t) => t[dentro..dentro + n].copy_from_slice(parte),
                None if parte.iter().all(|&b| b == 0) => {}
                None => {
                    let mut t = Box::new([0u8; TROZO]);
                    t[dentro..dentro + n].copy_from_slice(parte);
                    self.trozos.insert(k, t);
                }
            }
            hecho += n;
            pos += n as u64;
        }
        Ok(())
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        Ok(())
    }
}

fn si<T>(r: Result<T, ErrorArchivos>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

fn opciones(marca: u8) -> ext4::OpcionesFormato {
    let mut uuid = [marca; 16];
    uuid[0] = 0x4E;
    ext4::OpcionesFormato { etiqueta: String::from("PRUEBA"), uuid, ahora_s: HORA }
}

fn formatear<B: AparatoBloques>(aparato: B, marca: u8) -> Result<B, Falla> {
    ext4::formatear(aparato, &opciones(marca)).map_err(|e| Falla::texto(format!("{}", e)))
}

fn montar<B: AparatoBloques>(aparato: B) -> Result<ext4::Volumen<B>, Falla> {
    let v = ext4::montar_explicado(aparato, OpcionesMontaje::LECTURA_ESCRITURA)
        .map_err(|f| Falla::texto(format!("montar: {}: {}", f.error, f.motivo)))?;
    exigir(v.motivo_solo_lectura().is_none() && v.avisos().is_empty(), || {
        format!("montó con reparos: solo lectura {:?}, avisos {:?}", v.motivo_solo_lectura(), v.avisos())
    })?;
    Ok(v)
}

fn desmontar<B: AparatoBloques>(v: ext4::Volumen<B>) -> Result<B, Falla> {
    let (aparato, r) = v.desmontar();
    si(r, "desmontar")?;
    Ok(aparato)
}

fn sana<B: AparatoBloques>(v: &mut ext4::Volumen<B>, que: &str) -> Result<(), Falla> {
    let c = si(v.comprobar(), que)?;
    exigir(c.sana(), || {
        format!(
            "{}: no cuadra: {} bloques perdidos, {} sin marcar, {} compartidos, {} cuentas mal, {} nodos mal: {:?}",
            que, c.bloques_perdidos, c.bloques_sin_marcar, c.bloques_compartidos, c.cuentas_mal, c.nodos_mal, c.ejemplos
        )
    })
}

fn contenido(largo: usize) -> Vec<u8> {
    (0..largo).map(|i| (i * 7 + i / 4096) as u8).collect()
}

fn releer(v: &mut dyn SistemaArchivos, dir: &str, nombre: &str, esperado: &[u8]) -> Result<(), Falla> {
    let raiz = v.raiz();
    let d = si(v.buscar(raiz, dir.as_bytes()), "buscar el directorio")?;
    let n = si(v.buscar(d, nombre.as_bytes()), "buscar el archivo")?;
    let mut salida = vec![0u8; esperado.len()];
    let mut hecho = 0;
    while hecho < salida.len() {
        let k = si(v.leer(n, hecho as u64, &mut salida[hecho..]), "leer")?;
        exigir(k > 0, || format!("leer se quedó en {} de {} bytes", hecho, esperado.len()))?;
        hecho += k;
    }
    exigir(salida == esperado, || format!("«{}/{}» no se releyó igual", dir, nombre))
}

/// Formatea, monta, comprueba, escribe, vuelve a montar y relee.
fn un_tamano(bytes: u64, sector: usize, comprobar: bool, detalle: &mut Vec<String>) -> R {
    let mut disco = Disperso::nuevo(bytes, sector);
    disco.ensuciar();
    let reloj = Instante::ahora();
    let disco = formatear(disco, 1)?;
    detalle.push(format!(
        "formateado en {} escribiendo {} KiB",
        reloj.transcurrido(),
        disco.bytes_escritos / 1024
    ));

    let mut v = montar(disco)?;
    let raiz = v.raiz();
    let a = si(v.atributos(raiz), "atributos de la raíz")?;
    exigir(a.tipo == TipoNodo::Directorio && a.dueno == 0 && a.grupo == 0 && a.permisos.0 == 0o755, || {
        format!("la raíz no es un directorio 0:0 0755: {:?}", a)
    })?;
    si(v.buscar(raiz, b"lost+found"), "buscar lost+found")?;
    if comprobar {
        sana(&mut v, "recién formateado")?;
    }
    let info = si(v.info_volumen(), "info_volumen")?;
    detalle.push(format!("{:?}", info));

    let dir = si(v.crear(raiz, b"d", &NodoNuevo::directorio(Permisos(0o755), 0, 0)), "crear un directorio")?;
    // Suficientes entradas para que el directorio pase a tener índice.
    let cuantos = 300;
    for i in 0..cuantos {
        let nombre = format!("entrada-numero-{:04}", i);
        si(v.crear(dir, nombre.as_bytes(), &NodoNuevo::archivo(Permisos(0o644), 0, 0)), "crear una entrada")?;
    }
    let datos = contenido(1_500_000);
    let f = si(v.crear(dir, b"datos", &NodoNuevo::archivo(Permisos(0o600), 0, 0)), "crear el archivo")?;
    let mut hecho = 0;
    while hecho < datos.len() {
        let fin = (hecho + 60_000).min(datos.len());
        let k = si(v.escribir(f, hecho as u64, &datos[hecho..fin]), "escribir")?;
        exigir(k > 0, || String::from("escribir devolvió 0"))?;
        hecho += k;
    }
    let disco = desmontar(v)?;

    let mut v = montar(disco)?;
    releer(&mut v, "d", "datos", &datos)?;
    let raiz = v.raiz();
    let dir = si(v.buscar(raiz, b"d"), "buscar el directorio")?;
    for i in [0, 137, cuantos - 1] {
        si(v.buscar(dir, format!("entrada-numero-{:04}", i).as_bytes()), "buscar una entrada")?;
    }
    if comprobar {
        sana(&mut v, "después de escribir y volver a montar")?;
    }
    desmontar(v)?;
    Ok(dice(
        format!("formateó {} MiB, montó con escritura, creó {} entradas y 1,5 MB y los releyó", bytes >> 20, cuantos),
        if comprobar { "comprobar: sano las dos veces" } else { "montado dos veces (demasiado grande para comprobar)" },
    ))
}

fn encima_de_otro(detalle: &mut Vec<String>) -> R {
    let disco = formatear(Disperso::nuevo(64 << 20, 512), 2)?;
    let mut v = montar(disco)?;
    let raiz = v.raiz();
    si(v.crear(raiz, b"viejo", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), "crear")?;
    let disco = desmontar(v)?;
    let mut v = montar(formatear(disco, 3)?)?;
    let raiz = v.raiz();
    let r = v.buscar(raiz, b"viejo");
    exigir(r == Err(ErrorArchivos::NoExiste), || format!("el archivo del volumen anterior: {:?}", r))?;
    sana(&mut v, "formateado encima de otro")?;
    desmontar(v)?;

    let chico = ext4::formatear(Disperso::nuevo(1 << 20, 512), &opciones(4));
    let e = chico.err().ok_or_else(|| Falla::texto("formateó un aparato de 1 MiB"))?;
    detalle.push(format!("{}", e));
    let mut larga = opciones(4);
    larga.etiqueta = String::from("una etiqueta demasiado larga");
    let e2 = ext4::formatear(Disperso::nuevo(64 << 20, 512), &larga).err();
    exigir(e.error == ErrorArchivos::SinEspacio && e2.is_some_and(|x| x.error == ErrorArchivos::NombreLargo), || {
        String::from("los rechazos no dieron el error esperado")
    })?;
    Ok(dice("formateó encima de un volumen con archivos", "el nuevo está vacío y sano; rechazó 1 MiB y una etiqueta larga"))
}

const TIPO_ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
const TIPO_SISTEMA: &str = "4E555641-524F-4B00-8001-53495354454D";

fn tipo(texto: &str) -> Result<[u8; 16], Falla> {
    let g = guid_de_texto(texto).ok_or_else(|| Falla::texto(format!("guid_de_texto no entiende {}", texto)))?;
    exigir(guid_a_texto(&g) == texto, || format!("el GUID {} no vuelve igual a texto", texto))?;
    Ok(g)
}

fn si_gpt<T>(r: Result<T, String>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

fn leer_info(d: &mut Disperso) -> Result<gpt::Tabla, Falla> {
    gpt::leer_tabla(512, d.bloques, &mut |lba, n| {
        let mut v = vec![0u8; n as usize * 512];
        d.leer(lba, &mut v).map(|()| v)
    })
    .map_err(|e| Falla::texto(format!("leer_tabla: {:?}", e)))
}

/// Cómo tiene que quedar una tabla recién escrita.
fn en_su_sitio(d: &mut Disperso) -> Result<(), Falla> {
    let t = leer_info(d)?;
    let ultimo = d.bloques - 1;
    let i = t.info;
    exigir(
        i.estado == disco::estado_gpt::VALIDA && i.banderas == 1 && i.mbr == 1 && i.lba_respaldo == ultimo && i.ultimo_usable == ultimo - 33,
        || {
            format!(
                "estado {}, respaldo válido {}, mbr {}, respaldo en {} y usable hasta {} en un disco de {} sectores",
                i.estado, i.banderas, i.mbr, i.lba_respaldo, i.ultimo_usable, d.bloques
            )
        },
    )?;
    let mut mbr = vec![0u8; 512];
    d.leer(0, &mut mbr).map_err(|e| Falla::texto(format!("leer el MBR: {:?}", e)))?;
    let sectores = u32::from_le_bytes([mbr[458], mbr[459], mbr[460], mbr[461]]);
    exigir(u64::from(sectores) == ultimo, || format!("el MBR protector cubre {} sectores de {}", sectores, ultimo))
}

fn iguales(a: &[disco::InfoParticion], b: &[disco::InfoParticion]) -> Result<(), Falla> {
    let ver = |p: &disco::InfoParticion| (p.indice, p.primer_lba, p.ultimo_lba, p.atributos, p.tipo, p.unica, p.nombre);
    exigir(a.len() == b.len() && a.iter().zip(b).all(|(x, y)| ver(x) == ver(y)), || {
        format!("las particiones no coinciden: {:?} y {:?}", a, b)
    })
}

fn gpt_nueva() -> R {
    let mut d = Disperso::nuevo(1 << 30, 512);
    let mut t = TablaGpt::nueva(512, d.bloques, [7; 16]);
    let libres = t.libres();
    exigir(libres.len() == 1 && libres[0].0 == 2048, || format!("libres de una tabla vacía: {:?}", libres))?;
    let esp = si_gpt(t.agregar(tipo(TIPO_ESP)?, "arranque", 2048, 204_800, [1; 16]), "agregar")?;
    let (primero, cantidad) = t.libres()[0];
    let sis = si_gpt(t.agregar(tipo(TIPO_SISTEMA)?, "Nuvarok sistema ñ", primero, cantidad, [2; 16]), "agregar")?;
    exigir(esp == 0 && sis == 1 && t.libres().is_empty(), || format!("índices {} y {}, libres {:?}", esp, sis, t.libres()))?;
    exigir(t.agregar(tipo(TIPO_ESP)?, "pisa", 4096, 2048, [3; 16]).is_err(), || String::from("aceptó una partición que pisa otra"))?;
    exigir(t.quitar(5).is_err(), || String::from("quitó una partición que no está"))?;
    si_gpt(t.escribir(&mut d), "escribir")?;
    en_su_sitio(&mut d)?;
    let leida = si_gpt(TablaGpt::leer(&mut d), "releer")?;
    iguales(&t.particiones, &leida.particiones)?;
    iguales(&leida.particiones, &leer_info(&mut d)?.particiones)?;
    Ok(dice("tabla nueva en 1 GiB con dos particiones", "escrita con respaldo al final, MBR protector y releída igual"))
}

fn gpt_agrandada(detalle: &mut Vec<String>) -> R {
    // Como una imagen copiada con dd a un aparato mayor.
    let mut chico = Disperso::nuevo(128 << 20, 512);
    let mut t = TablaGpt::nueva(512, chico.bloques, [9; 16]);
    si_gpt(t.agregar(tipo(TIPO_ESP)?, "arranque", 2048, 65_536, [11; 16]), "agregar")?;
    si_gpt(t.agregar(tipo(TIPO_SISTEMA)?, "pruebas", 67_584, 32_768, [12; 16]), "agregar")?;
    t.particiones[1].atributos = 1 << 60;
    si_gpt(t.escribir(&mut chico), "escribir en el chico")?;
    let guid = leer_info(&mut chico)?.info.disco_guid;
    let mut grande = chico.clone();
    grande.bloques = (1 << 30) / 512;
    // Código de arranque que hay que conservar.
    let mut mbr = vec![0u8; 512];
    grande.leer(0, &mut mbr).map_err(|e| Falla::texto(format!("leer: {:?}", e)))?;
    mbr[0] = 0xEB;
    mbr[1] = 0x3C;
    grande.escribir(0, &mbr).map_err(|e| Falla::texto(format!("escribir: {:?}", e)))?;

    let antes = leer_info(&mut grande)?.info;
    detalle.push(format!("copiada: respaldo en {}, usable hasta {}", antes.lba_respaldo, antes.ultimo_usable));
    let mut t = si_gpt(TablaGpt::leer(&mut grande), "leer la copiada")?;
    let originales = t.particiones.clone();
    let libres = t.libres();
    let (primero, cantidad) = *libres.last().ok_or_else(|| Falla::texto("no hay espacio libre en el disco agrandado"))?;
    exigir(primero + cantidad > chico.bloques, || format!("lo libre no llega al final nuevo: {:?}", libres))?;
    let n = si_gpt(t.agregar(tipo(TIPO_SISTEMA)?, "nueva", primero, cantidad, [13; 16]), "agregar")?;
    si_gpt(t.escribir(&mut grande), "escribir en el grande")?;
    en_su_sitio(&mut grande)?;
    iguales(&t.particiones, &leer_info(&mut grande)?.particiones)?;

    // Sin la primaria, la de respaldo del final dice lo mismo.
    let mut roto = grande.clone();
    roto.escribir(1, &[0u8; 512]).map_err(|e| Falla::texto(format!("escribir: {:?}", e)))?;
    let r = leer_info(&mut roto)?;
    exigir(r.info.estado == disco::estado_gpt::SOLO_RESPALDO && r.info.disco_guid == guid, || {
        format!("sin la primaria quedó en estado {}", r.info.estado)
    })?;
    iguales(&t.particiones, &r.particiones)?;

    let mut t = si_gpt(TablaGpt::leer(&mut grande), "releer")?;
    si_gpt(t.quitar(n), "quitar")?;
    si_gpt(t.escribir(&mut grande), "escribir sin la nueva")?;
    en_su_sitio(&mut grande)?;
    let fin = leer_info(&mut grande)?;
    iguales(&originales, &fin.particiones)?;
    grande.leer(0, &mut mbr).map_err(|e| Falla::texto(format!("leer: {:?}", e)))?;
    exigir(fin.info.disco_guid == guid && mbr[0] == 0xEB && mbr[1] == 0x3C, || {
        String::from("cambió el GUID del disco o se perdió el código del MBR")
    })?;
    Ok(dice(
        "GPT de 128 MiB en un disco de 1 GiB: agregó, releyó y quitó una partición",
        "respaldo movido al final; GUID, atributos y nombres conservados",
    ))
}

/// Las secciones sobre discos en memoria.
pub fn ejecutar(informe: &mut Informe) {
    informe.seccion("formatear_ext4");
    informe.probar_con("ext4 de 16 MiB (bloques de 1024)", |d| un_tamano(16 << 20, 512, true, d));
    informe.probar_con("ext4 de 300 MiB (varios grupos)", |d| un_tamano(300 << 20, 512, true, d));
    informe.probar_con("ext4 de 3 GiB (varios flex_bg)", |d| un_tamano(3 << 30, 512, true, d));
    informe.probar_con("ext4 de 3 TiB con sectores de 4096", |d| un_tamano(3 << 40, 4096, false, d));
    informe.probar_con("Formatear encima de otro y lo que no se puede formatear", encima_de_otro);

    informe.seccion("gpt");
    informe.probar("GPT nueva: agregar, escribir y releer", gpt_nueva);
    informe.probar_con("GPT copiada a un disco mayor: el respaldo va al final real", gpt_agrandada);
}

// ---- Montaje por el servicio `archivos` -----------------------------------

const PROGRAMA: &str = "archivos.elf";

struct Servicio {
    lanzado: Lanzado,
    cliente: Cliente,
}

fn ok<T>(r: Result<T, ErrorServicio>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

fn lanzar_servicio(ctx: &Ctx, inicio: &Inicio) -> Result<Servicio, Falla> {
    let programa = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre == PROGRAMA)
        .ok_or_else(|| Falla::con_error("el paquete de arranque no trae «archivos.elf»", nv::Error::NoEncontrado))?;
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
    let archivo = Archivo { nombre: PROGRAMA, memoria: &programa.memoria, desplazamiento: 0, largo };
    let lanzado = lanzar(ctx.grupo()?, "archivos", &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    Ok(Servicio { lanzado, cliente: Cliente::nuevo(nuestro) })
}

fn montar_zona(s: &Cliente, punto: &str, usb: &Usb, zona: &ZonaUsb) -> Result<u32, ErrorServicio> {
    let canal = usb.cliente().conectar_canal().map_err(ErrorServicio::Sistema)?;
    let (desde, cantidad) = zona.rango(Uso::Capas);
    let (id, r) =
        s.montar_disco(punto, &canal, archivos::discos::Origen::Usb(zona.id), zona.tamano_bloque, desde, cantidad, "", &OpcionesMontar::default())?;
    if r.solo_lectura {
        return Err(ErrorServicio::Archivos {
            error: ErrorArchivos::SoloLectura,
            texto: format!("montó de solo lectura: {} {:?}", r.motivo_solo_lectura, r.avisos),
        });
    }
    Ok(id)
}

fn niega<T>(r: Result<T, ErrorServicio>, esperado: ErrorArchivos, que: &str) -> Result<(), Falla> {
    match r {
        Err(e) if e.es(esperado) => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba «{}» y llegó «{}»", que, esperado, e))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba «{}» y salió bien", que, esperado))),
    }
}

fn en_la_usb(s: &Cliente, usb: &Usb, zona: &ZonaUsb, detalle: &mut Vec<String>) -> R {
    let reloj = Instante::ahora();
    formatear(zona.abrir(usb, Uso::Capas), 5)?;
    detalle.push(format!("zona formateada en {}", reloj.transcurrido()));
    ok(s.crear_directorio("/usb", 0o755), "crear /usb")?;
    ok(s.crear_directorio("/otra", 0o755), "crear /otra")?;
    ok(montar_zona(s, "/usb", usb, zona), "montar")?;
    niega(montar_zona(s, "/otra", usb, zona), ErrorArchivos::Ocupado, "montar dos veces lo mismo")?;
    let sin = ok(s.crear_conexion(&Credencial::nueva(1000, 1000), 0), "crear una conexión sin todos los permisos")?;
    niega(montar_zona(&sin, "/otra", usb, zona), ErrorArchivos::SinPermiso, "montar sin todos los permisos")?;

    let datos = contenido(300_000);
    ok(s.escribir_archivo("/usb/datos", &datos, 0o644), "escribir")?;
    ok(s.desmontar("/usb", false), "desmontar")?;
    ok(montar_zona(s, "/usb", usb, zona), "montar otra vez")?;
    let leido = ok(s.leer_todo("/usb/datos"), "releer")?;
    exigir(leido == datos, || format!("se releyeron {} bytes distintos de los {} escritos", leido.len(), datos.len()))?;
    ok(s.desmontar("/usb", false), "desmontar al final")?;

    let mut v = montar(zona.abrir(usb, Uso::Capas))?;
    sana(&mut v, "la zona después del servicio")?;
    desmontar(v)?;
    Ok(dice(
        "formateó la zona, la montó por archivos, escribió, desmontó, montó y releyó 300 000 bytes",
        "iguales y el volumen sano; rechazó el doble montaje y la conexión sin permisos",
    ))
}

/// El origen `DISCO` sobre la zona de capas de la partición de pruebas (la
/// sección `capas` ya terminó con ella).
pub fn montaje_usb(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio, usb: Option<&Usb>, zona: Option<&ZonaUsb>) {
    informe.seccion("montaje DISCO en la zona de pruebas de la USB");
    informe.probar_con("Montar por archivos un tramo de un disco USB", |detalle| {
        let (Some(usb), Some(zona)) = (usb, zona) else {
            return Err(Falla::texto("sin USB o sin la zona de pruebas"));
        };
        let s = lanzar_servicio(ctx, inicio)?;
        let r = en_la_usb(&s.cliente, usb, zona, detalle);
        let _ = s.lanzado.proceso.terminar(0);
        r
    });
}
