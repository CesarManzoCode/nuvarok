//! El servicio `ancla` (`usuario/ancla`): sesiones, super sudo, negativas,
//! recursos, conexiones del dueño y discos.
//!
//! Lanza sus propios `archivos.elf` (raíz en memoria), `usuarios.elf` y
//! `ancla.elf`. Los servicios `usb`, `disco` y `configuracion` que ve el ancla
//! son hilos de esta prueba: los tres discos (el USB de arranque, otro USB y
//! uno interno) están en memoria. Nada toca un disco real.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use archivos::Cliente as ClienteArchivos;
use biblioteca as nv;
use comun::archivos::{Credencial, ErrorArchivos, Permisos};
use comun::bloques::AparatoBloques;
use entorno::ancla::{Ancla, Disco, proteccion};
use entorno::codec::{Escritor, Lector};
use entorno::configuracion::{Configuracion, orden as orden_conf};
use entorno::llamar::{Fallo, R as RA};
use entorno::servidor::{Atender, Contestacion, Servidor, canal_adjunto};
use nv::canal::ManijaRecibida;
use nv::hilo::{self, HiloUnido};
use nv::interfaz::{PLAZO_INFINITO, TipoRecurso, modo_espera, papel, proteccion_base, senales};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Inicio, Proceso, Puerto};
use usb::{EventoUsb, InfoAlmacen, Peticion, PeticionAlmacen, Respuesta, bytes_de, estado_almacen, operacion, tipo_evento};
use usuarios::cliente::Cliente as ClienteUsuarios;
use usuarios::modelo::{NuevoUsuario, Politica};

use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

const CLAVE: &[u8] = b"la-llave-del-dueno";
const CLAVE_NUEVA: &[u8] = b"otra-llave-distinta";
const CLAVE_PERSONA: &[u8] = b"clave-de-persona-1";

const ID_ARRANQUE: u32 = 0x0101;
const ID_OTRO: u32 = 0x0102;
const BLOQUES_ARRANQUE: u64 = 16_384;
const BLOQUES_OTRO: u64 = 2_048;
const BLOQUES_INTERNO: u64 = 16_384;
/// La partición EFI del disco de arranque y del interno.
const EFI: (u64, u64) = (2_048, 4_095);
/// La de datos, con un volumen FAT12.
const DATOS: (u64, u64) = (4_096, 6_143);
const LIBRE: u64 = 8_192;

fn ok<T>(r: RA<T>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::con_error(format!("{}: {}", que, e), e.error))
}

fn otro<T, E: core::fmt::Display>(r: Result<T, E>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

/// Exige que falle con ese error y que el texto lo diga.
fn niega<T>(r: RA<T>, error: Error, dice_: &str, que: &str) -> Result<String, Falla> {
    match r {
        Err(Fallo { error: e, texto }) if e == error && texto.contains(dice_) => Ok(texto),
        Err(f) => Err(Falla::texto(format!("{}: se esperaba {:?} diciendo «{}» y llegó {:?}: {}", que, error, dice_, f.error, f.texto))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba una negativa y salió bien", que))),
    }
}

fn como_se_levanta(nombre: &str) -> String {
    format!("con el super sudo se hace: super-sudo {}", nombre)
}

fn revocada(c: &ClienteArchivos, que: &str) -> Result<(), Falla> {
    match c.atributos("/") {
        Err(e) if e.es(ErrorArchivos::Revocada) => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba la conexión revocada y llegó: {}", que, e))),
        Ok(_) => Err(Falla::texto(format!("{}: la conexión del dueño sigue valiendo", que))),
    }
}

// ---------------------------------------------------------------------------
// El `usb` simulado
// ---------------------------------------------------------------------------

struct DiscosFalsos {
    arranque: Vec<u8>,
    otro: Vec<u8>,
    /// Al ponerlo, el próximo que pida la lista ve irse y volver al otro.
    reconectar: Arc<AtomicBool>,
}

fn info(id: u32, bloques: u64, modelo: &[u8]) -> InfoAlmacen {
    let mut a = InfoAlmacen { id, estado: estado_almacen::LISTO, tamano_bloque: 512, bloques, ..InfoAlmacen::default() };
    a.vendedor[..6].copy_from_slice(b"PRUEBA");
    a.modelo[..modelo.len()].copy_from_slice(modelo);
    a
}

impl DiscosFalsos {
    fn disco(&mut self, id: u32) -> Option<&mut Vec<u8>> {
        match id {
            ID_ARRANQUE => Some(&mut self.arranque),
            ID_OTRO => Some(&mut self.otro),
            _ => None,
        }
    }

    /// El cuerpo de la respuesta, o el error.
    fn orden(&mut self, datos: &[u8], cabecera: &mut Respuesta) -> Result<Vec<u8>, Error> {
        let p: Peticion = usb::leer(datos).unwrap_or_default();
        match p.operacion {
            operacion::ALMACENES => {
                cabecera.total = 2;
                cabecera.cantidad = 2;
                let mut v = Vec::new();
                v.extend_from_slice(bytes_de(&info(ID_ARRANQUE, BLOQUES_ARRANQUE, b"arranque")));
                v.extend_from_slice(bytes_de(&info(ID_OTRO, BLOQUES_OTRO, b"otro")));
                Ok(v)
            }
            operacion::ALMACEN_LEER | operacion::ALMACEN_ESCRIBIR => {
                let p: PeticionAlmacen = usb::leer(datos)?;
                let (desde, largo) = (p.lba as usize * 512, p.bloques as usize * 512);
                let disco = self.disco(p.dispositivo).ok_or(Error::NoEncontrado)?;
                let tramo = disco.get_mut(desde..desde + largo).ok_or(Error::FueraDeRango)?;
                if p.operacion == operacion::ALMACEN_LEER {
                    return Ok(tramo.to_vec());
                }
                let nuevos = datos.get(core::mem::size_of::<PeticionAlmacen>()..).ok_or(Error::FormatoInvalido)?;
                if nuevos.len() != largo {
                    return Err(Error::ArgumentoInvalido);
                }
                tramo.copy_from_slice(nuevos);
                Ok(Vec::new())
            }
            operacion::ALMACEN_VACIAR => Ok(Vec::new()),
            _ => Err(Error::NoSoportado),
        }
    }

    /// Atiende hasta que se cierren todas las conexiones.
    fn servir(mut self, primera: Canal) -> Result<(), Error> {
        let puerto = Puerto::crear()?;
        let observar = |puerto: &Puerto, c: &Canal, clave| puerto.observar(c, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL);
        observar(&puerto, &primera, 0)?;
        let mut conexiones = vec![Some(primera)];
        let mut avisos: Vec<Canal> = Vec::new();
        while conexiones.iter().any(Option::is_some) {
            for paquete in puerto.esperar_varios(16, PLAZO_INFINITO)? {
                let i = paquete.clave as usize;
                let Some(canal) = &conexiones[i] else { continue };
                let p = match canal.leer_peticion() {
                    Ok(p) => p,
                    Err(Error::DebeEsperar) => continue,
                    Err(_) => {
                        let _ = puerto.cancelar_espera(paquete.clave);
                        conexiones[i] = None;
                        continue;
                    }
                };
                let pedido: Peticion = usb::leer(&p.datos).unwrap_or_default();
                if pedido.operacion == operacion::ALMACENES && self.reconectar.swap(false, Ordering::SeqCst) {
                    for tipo in [tipo_evento::DESCONEXION, tipo_evento::CONEXION] {
                        let e = EventoUsb { tipo, dispositivo: ID_OTRO, ..EventoUsb::default() };
                        avisos.retain(|c| c.escribir(bytes_de(&e)).is_ok());
                    }
                }
                let mut cabecera = Respuesta::default();
                let mut nueva = None;
                let cuerpo = match pedido.operacion {
                    operacion::SUSCRIBIR => canal_adjunto(p.manijas).map_err(|f| f.error).map(|c| {
                        avisos.push(c);
                        Vec::new()
                    }),
                    operacion::CONECTAR => canal_adjunto(p.manijas).map_err(|f| f.error).map(|c| {
                        nueva = Some(c);
                        Vec::new()
                    }),
                    _ => self.orden(&p.datos, &mut cabecera),
                };
                let cuerpo = cuerpo.unwrap_or_else(|e| {
                    cabecera.estado = -(e as i32);
                    format!("el usb de prueba no pudo: {}", e.nombre()).into_bytes()
                });
                let mut bytes = bytes_de(&cabecera).to_vec();
                bytes.extend_from_slice(&cuerpo);
                canal.responder(p.id, &bytes)?;
                if let Some(c) = nueva {
                    observar(&puerto, &c, conexiones.len() as u64)?;
                    conexiones.push(Some(c));
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// El `disco` simulado
// ---------------------------------------------------------------------------

/// Un solo disco interno, el 0.
fn orden_interno(datos: &mut [u8], p: &disco::Peticion, cuerpo: &[u8], r: &mut disco::Respuesta) -> Result<Vec<u8>, Error> {
    use disco::operacion as op;
    match p.operacion {
        op::LISTAR => {
            let mut d = disco::InfoDisco { sectores: BLOQUES_INTERNO, tamano_sector: 512, tipo: disco::tipo_disco::ATA, ..Default::default() };
            d.modelo[..7].copy_from_slice(b"INTERNO");
            r.total = 1;
            r.cantidad = 1;
            Ok(disco::bytes_de(&d).to_vec())
        }
        op::LEER | op::ESCRIBIR if p.disco == 0 && p.particion == disco::SIN_PARTICION => {
            let desde = p.lba as usize * 512;
            let tramo = datos.get_mut(desde..desde + p.largo as usize).ok_or(Error::FueraDeRango)?;
            if p.operacion == op::LEER {
                return Ok(tramo.to_vec());
            }
            if cuerpo.len() != tramo.len() {
                return Err(Error::ArgumentoInvalido);
            }
            tramo.copy_from_slice(cuerpo);
            r.valor = u64::from(p.largo);
            Ok(Vec::new())
        }
        op::VACIAR => Ok(Vec::new()),
        op::ERRORES => Ok(Vec::new()),
        _ => Err(Error::NoSoportado),
    }
}

/// Atiende hasta que se cierren todas las conexiones.
fn servir_interno(mut datos: Vec<u8>, primera: Canal) -> Result<(), Error> {
    let puerto = Puerto::crear()?;
    let observar = |c: &Canal, clave| puerto.observar(c, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL);
    observar(&primera, 0)?;
    let mut conexiones = vec![Some(primera)];
    while conexiones.iter().any(Option::is_some) {
        for paquete in puerto.esperar_varios(16, PLAZO_INFINITO)? {
            let i = paquete.clave as usize;
            let Some(canal) = &conexiones[i] else { continue };
            let m = match canal.leer_peticion() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => continue,
                Err(_) => {
                    let _ = puerto.cancelar_espera(paquete.clave);
                    conexiones[i] = None;
                    continue;
                }
            };
            let p: disco::Peticion = disco::leer(&m.datos)?;
            let mut r = disco::Respuesta::default();
            let mut nueva = None;
            let hecho = if p.operacion == disco::operacion::CONECTAR {
                canal_adjunto(m.manijas).map_err(|f| f.error).map(|c| {
                    nueva = Some(c);
                    Vec::new()
                })
            } else {
                orden_interno(&mut datos, &p, &m.datos[core::mem::size_of::<disco::Peticion>()..], &mut r)
            };
            let cuerpo = hecho.unwrap_or_else(|e| {
                r.estado = -(e as i32);
                Vec::new()
            });
            let mut bytes = disco::bytes_de(&r).to_vec();
            bytes.extend_from_slice(&cuerpo);
            canal.responder(m.id, &bytes)?;
            if let Some(c) = nueva {
                observar(&c, conexiones.len() as u64)?;
                conexiones.push(Some(c));
            }
        }
    }
    Ok(())
}

/// Una GPT de 128 entradas con las particiones dadas, con su copia al final.
fn escribir_gpt(disco: &mut [u8], particiones: &[([u8; 16], (u64, u64))]) {
    let n = (disco.len() / 512) as u64;
    disco[450] = 0xEE;
    disco[454..458].copy_from_slice(&1u32.to_le_bytes());
    disco[458..462].copy_from_slice(&((n - 1) as u32).to_le_bytes());
    disco[510] = 0x55;
    disco[511] = 0xAA;
    let mut entradas = vec![0u8; 128 * 128];
    for (i, (tipo, (primero, ultimo))) in particiones.iter().enumerate() {
        let e = &mut entradas[i * 128..(i + 1) * 128];
        e[0..16].copy_from_slice(tipo);
        e[16] = i as u8 + 1;
        e[32..40].copy_from_slice(&primero.to_le_bytes());
        e[40..48].copy_from_slice(&ultimo.to_le_bytes());
    }
    let crc_entradas = disco::gpt::crc32(&entradas);
    for (propia, otra, tabla) in [(1u64, n - 1, 2u64), (n - 1, 1, n - 33)] {
        let mut h = [0u8; 92];
        h[0..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&propia.to_le_bytes());
        h[32..40].copy_from_slice(&otra.to_le_bytes());
        h[40..48].copy_from_slice(&34u64.to_le_bytes());
        h[48..56].copy_from_slice(&(n - 34).to_le_bytes());
        h[56..72].copy_from_slice(&[0x4E; 16]);
        h[72..80].copy_from_slice(&tabla.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        h[88..92].copy_from_slice(&crc_entradas.to_le_bytes());
        let crc = disco::gpt::crc32(&h);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        let d = propia as usize * 512;
        disco[d..d + 92].copy_from_slice(&h);
        let t = tabla as usize * 512;
        disco[t..t + entradas.len()].copy_from_slice(&entradas);
    }
}

/// Los dos discos USB y el interno, que es una copia del de arranque.
fn discos_falsos(inicio: &Inicio, reconectar: Arc<AtomicBool>) -> Result<(DiscosFalsos, Vec<u8>), Falla> {
    const TIPO_EFI: [u8; 16] = [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B];
    const TIPO_DATOS: [u8; 16] = [0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4];
    let mut arranque = vec![0u8; BLOQUES_ARRANQUE as usize * 512];
    escribir_gpt(&mut arranque, &[(TIPO_EFI, EFI), (TIPO_DATOS, DATOS)]);
    let fat = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre == "fat12.img")
        .ok_or_else(|| Falla::texto("el paquete de arranque no trae «fat12.img»"))?;
    let largo = (fat.memoria.tamano().en("MemoriaTamano")? as usize).min((DATOS.1 - DATOS.0 + 1) as usize * 512);
    let d = DATOS.0 as usize * 512;
    fat.memoria.leer(0, &mut arranque[d..d + largo]).en("MemoriaLeer")?;
    let interno = arranque.clone();
    Ok((DiscosFalsos { arranque, otro: vec![0xA5; BLOQUES_OTRO as usize * 512], reconectar }, interno))
}

// ---------------------------------------------------------------------------
// La `configuracion` simulada
// ---------------------------------------------------------------------------

struct ConfFalsa {
    valores: Vec<(String, String)>,
    avisos: Vec<Canal>,
}

impl Atender for ConfFalsa {
    fn peticion(&mut self, _s: &mut Servidor, _c: u64, op: u32, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> RA<Contestacion> {
        let mut e = Escritor::default();
        match op {
            orden_conf::LEER => {
                let clave = cuerpo.texto()?;
                let v = self.valores.iter().find(|v| v.0 == clave).ok_or(Error::NoEncontrado)?;
                e.texto(&v.1);
            }
            orden_conf::SUSCRIBIR => self.avisos.push(canal_adjunto(manijas)?),
            orden_conf::FIJAR => {
                let (clave, valor) = (cuerpo.texto()?, cuerpo.texto()?);
                self.valores.retain(|v| v.0 != clave);
                self.valores.push((clave.clone(), valor));
                let mut aviso = Escritor::default();
                aviso.textos(&[clave]);
                self.avisos.retain(|c| c.escribir(&aviso.0).is_ok());
            }
            _ => return Err(Error::NoSoportado.into()),
        }
        Ok(e.into())
    }
}

fn conf_falsa() -> ConfFalsa {
    let mut valores: Vec<(String, String)> =
        proteccion::NOMBRES.iter().map(|(_, n)| (format!("ancla.{}", n), String::from("si"))).collect();
    // Una quitada para ver llegar la primera lectura.
    for v in &mut valores {
        if v.0 == "ancla.aparatos" {
            v.1 = String::from("no");
        }
    }
    valores.push((String::from("cuentas.intentos"), String::from("3")));
    valores.push((String::from("cuentas.espera_segundos"), String::from("1")));
    ConfFalsa { valores, avisos: Vec::new() }
}

// ---------------------------------------------------------------------------
// Lo que queda vivo durante la sección
// ---------------------------------------------------------------------------

struct Mundo {
    lanzados: Vec<Lanzado>,
    hilos: Vec<HiloUnido>,
    arch: ClienteArchivos,
    anonima: ClienteUsuarios,
    /// Las sesiones de entrada en `usuarios`.
    u_ana: ClienteUsuarios,
    u_beto: ClienteUsuarios,
    /// La primera conexión con el ancla y las de cada persona.
    sistema: Ancla,
    dueno: Ancla,
    ana: Ancla,
    beto: Ancla,
    conf: Configuracion,
    reconectar: Arc<AtomicBool>,
}

fn entrega_canal(canal: Canal, nombre: &str) -> Entrega {
    Entrega { manija: canal.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(nombre) }
}

fn lanzar_programa(ctx: &Ctx, inicio: &Inicio, programa: &str, nombre: &str, entregas: Vec<Entrega>) -> Result<Lanzado, Falla> {
    let p = inicio
        .programas_con_indice()
        .iter()
        .find(|p| p.nombre == programa)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", programa), Error::NoEncontrado))?;
    let largo = p.memoria.tamano().en("MemoriaTamano")?;
    let archivo = Archivo { nombre: programa, memoria: &p.memoria, desplazamiento: 0, largo };
    lanzar(ctx.grupo()?, nombre, &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar {}: {}: {}", programa, f.paso, f.detalle), f.error))
}

fn conexion_del_dueno(arch: &ClienteArchivos) -> Result<Canal, Falla> {
    Ok(otro(arch.crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0), "conexión del dueño con archivos")?.en_canal())
}

fn entrar(anonima: &ClienteUsuarios, nombre: &str, clave: &[u8]) -> Result<ClienteUsuarios, Falla> {
    let u = otro(anonima.abrir_conexion(), "abrir una conexión con usuarios")?;
    otro(u.entrar(nombre, clave), "entrar")?;
    Ok(u)
}

/// Una conexión con el ancla que habla por la sesión `u`, como las que arma `sistema`.
fn de(sistema: &Ancla, u: &ClienteUsuarios) -> Result<Ancla, Falla> {
    let c = ok(sistema.conectar(), "conectar con el ancla")?;
    let testigo = otro(u.testigo(), "testigo")?;
    ok(c.identificar(testigo.canal()), "identificar")?;
    Ok(c)
}

fn lanzar_todo(ctx: &Ctx, inicio: &Inicio, salida: &mut Option<Mundo>) -> R {
    let t = Instante::ahora();
    let mut hilos = Vec::new();
    let mut lanzados = Vec::new();
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let energia = ctx.raiz()?.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
    let grupo = ctx.grupo()?.duplicar_igual().en("ManijaDuplicar(grupo)")?;
    let entregas = vec![
        entrega_canal(suyo, archivos::NOMBRE_CANAL),
        Entrega { manija: energia.en_manija(), papel: papel::RECURSO, indice: TipoRecurso::Energia as u32, nombre: String::from(nv::energia::NOMBRE_ENTREGA) },
        Entrega { manija: grupo, papel: papel::GRUPO_RAIZ, indice: 0, nombre: String::new() },
    ];
    lanzados.push(lanzar_programa(ctx, inicio, "archivos.elf", "archivos", entregas)?);
    let arch = ClienteArchivos::nuevo(nuestro);

    let (anonima, suyo) = Canal::crear().en("CanalCrear")?;
    let entregas = vec![
        entrega_canal(suyo, usuarios::NOMBRE_CANAL),
        entrega_canal(conexion_del_dueno(&arch)?, usuarios::NOMBRE_ARCHIVOS),
    ];
    lanzados.push(lanzar_programa(ctx, inicio, "usuarios.elf", "usuarios", entregas)?);
    let anonima = ClienteUsuarios::nuevo(anonima);
    let u_dueno = entrar(&anonima, "dueno", b"")?;
    let politica = Politica { intentos: 3, espera_inicial_ms: 500, espera_maxima_ms: 2_000, largo_minimo: 8, memoria_kib: 256, pasadas: 1, carriles: 1 };
    otro(u_dueno.configurar_politica(&politica), "política de la prueba")?;
    for nombre in ["ana", "beto"] {
        let nuevo = NuevoUsuario { nombre: String::from(nombre), completo: String::from(nombre), ..NuevoUsuario::default() };
        otro(u_dueno.alta_usuario(&nuevo, false), "alta")?;
        otro(u_dueno.fijar_contrasena(nombre, CLAVE_PERSONA), "contraseña")?;
    }
    let u_ana = entrar(&anonima, "ana", CLAVE_PERSONA)?;
    let u_beto = entrar(&anonima, "beto", CLAVE_PERSONA)?;

    let reconectar = Arc::new(AtomicBool::new(false));
    let (discos, interno) = discos_falsos(inicio, reconectar.clone())?;
    let (usb_cliente, usb_servicio) = Canal::crear().en("CanalCrear")?;
    hilos.push(
        hilo::lanzar("usb-falso", move || match discos.servir(usb_servicio) {
            Ok(()) => 0,
            Err(e) => -(e as i64),
        })
        .en("HiloCrear")?,
    );
    let (disco_cliente, disco_servicio) = Canal::crear().en("CanalCrear")?;
    hilos.push(
        hilo::lanzar("disco-falso", move || match servir_interno(interno, disco_servicio) {
            Ok(()) => 0,
            Err(e) => -(e as i64),
        })
        .en("HiloCrear")?,
    );
    let (conf_cliente, conf_servicio) = Canal::crear().en("CanalCrear")?;
    hilos.push(
        hilo::lanzar("configuracion-falsa", move || {
            let mut quien = conf_falsa();
            match Servidor::nuevo("configuracion-falsa") {
                Ok(mut s) => s.atender(conf_servicio, &mut quien),
                Err(e) => -(e as i64),
            }
        })
        .en("HiloCrear")?,
    );

    let (arranque, arranque_servicio) = Canal::crear().en("CanalCrear")?;
    let (clase, numero) = archivos::discos::Origen::Usb(ID_ARRANQUE).numeros();
    arranque.escribir(&[clase.to_le_bytes(), numero.to_le_bytes()].concat()).en("CanalEscribir")?;
    let (sistema, suyo) = Canal::crear().en("CanalCrear")?;
    let raiz = ctx.raiz()?.duplicar_igual().en("ManijaDuplicar(raíz)")?;
    // La sesión del dueño que el ancla recibe es suya: otra entrada.
    let del_ancla = entrar(&anonima, "dueno", b"")?;
    let entregas = vec![
        entrega_canal(suyo, entorno::ancla::NOMBRE_CANAL),
        entrega_canal(conexion_del_dueno(&arch)?, entorno::sesion::ARCHIVOS),
        entrega_canal(del_ancla.en_canal(), entorno::sesion::USUARIOS),
        entrega_canal(usb_cliente, entorno::sesion::USB),
        entrega_canal(disco_cliente, entorno::sistema::recibe::DISCO),
        entrega_canal(arranque_servicio, entorno::sistema::recibe::ARRANQUE),
        Entrega { manija: raiz, papel: papel::RECURSO_RAIZ, indice: 0, nombre: String::new() },
    ];
    lanzados.push(lanzar_programa(ctx, inicio, entorno::ancla::NOMBRE_ARCHIVO, "ancla", entregas)?);
    let sistema = Ancla::nueva(sistema);
    let dueno = de(&sistema, &u_dueno)?;
    let ana = de(&sistema, &u_ana)?;
    let beto = de(&sistema, &u_beto)?;
    *salida = Some(Mundo {
        lanzados,
        hilos,
        arch,
        anonima,
        u_ana,
        u_beto,
        sistema,
        dueno,
        ana,
        beto,
        conf: Configuracion::nueva(conf_cliente),
        reconectar,
    });
    Ok(dice("arrancó archivos, usuarios, ancla y los tres servicios simulados, y armó las conexiones de cada persona", t.transcurrido()))
}

/// Espera a que el ancla aplique la configuración.
fn esperar_puestas(a: &Ancla, puestas: u32) -> Result<(), Falla> {
    let limite = Instante::ahora().mas(Duracion::desde_s(5));
    loop {
        let e = ok(a.estado(), "estado")?;
        if e.puestas == puestas {
            return Ok(());
        }
        exigir(!limite.vencido(), || format!("las protecciones puestas siguen en {:#x} y se esperaba {:#x}", e.puestas, puestas))?;
        hilo::dormir(Duracion::desde_ms(20));
    }
}

fn al_principio(m: &mut Mundo) -> R {
    let e = ok(m.sistema.estado(), "estado del sistema")?;
    exigir(!e.definido && e.puestas == proteccion::TODAS && e.levantadas == 0 && e.persona == "sistema", || format!("estado inicial: {:?}", e))?;
    let a = ok(m.ana.estado(), "estado de ana")?;
    exigir(a.persona == "ana", || format!("la conexión de ana dice ser «{}»", a.persona))?;
    niega(m.ana.levantar(proteccion::DISCOS, 1, CLAVE), Error::EstadoIncorrecto, "super-sudo definir", "levantar sin llave")?;
    let testigo = otro(m.u_beto.testigo(), "testigo")?;
    niega(m.ana.identificar(testigo.canal()), Error::SinDerechos, "ya habla por una persona", "identificar otra vez")?;
    let c = ok(m.sistema.conectar(), "conectar")?;
    let (suelto, _otro) = Canal::crear().en("CanalCrear")?;
    niega(c.identificar(&suelto), Error::SinDerechos, "testigo", "identificar con un canal cualquiera")?;
    Ok(dice("miró el estado, identificó mal y pidió levantar sin llave", "todo puesto, nada levantado"))
}

fn definir(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    niega(m.ana.definir(CLAVE), Error::SinDerechos, "llave del dueño", "ana define")?;
    ok(m.dueno.definir(CLAVE), "el dueño define")?;
    niega(m.sistema.definir(CLAVE_NUEVA), Error::YaExiste, "ya hay super sudo", "definir otra vez")?;
    let dir = otro(m.arch.atributos("/sistema/ancla"), "/sistema/ancla")?;
    let a = otro(m.arch.atributos("/sistema/ancla/super-sudo"), "super-sudo")?;
    exigir(dir.permisos == Permisos(0o700) && a.permisos == Permisos(0o600), || format!("permisos {:o} y {:o}", dir.permisos.0, a.permisos.0))?;
    let texto = String::from_utf8(otro(m.arch.leer_todo("/sistema/ancla/super-sudo"), "leer")?).unwrap_or_default();
    detalle.push(format!("guardado: {}", texto));
    exigir(texto.starts_with("argon2id$v=19$m=19456,t=2,p=1$") && !texto.contains("la-llave"), || String::from("no es la derivación esperada"))?;
    Ok(dice("definió el super sudo desde la sesión del dueño", "guardado derivado, 0600 en un directorio 0700"))
}

fn configuracion(m: &mut Mundo) -> R {
    let c = ok(m.conf.conectar(), "conectar con configuracion")?.0.en_canal();
    niega(m.beto.configuracion(&c), Error::SinDerechos, "primera conexión", "configuración por otra conexión")?;
    ok(m.sistema.configuracion(&c), "dar la configuración")?;
    esperar_puestas(&m.sistema, proteccion::TODAS & !proteccion::APARATOS)?;
    ok(m.conf.fijar("ancla.aparatos", "si", None), "fijar")?;
    esperar_puestas(&m.sistema, proteccion::TODAS)?;
    Ok(dice("le dio la configuración y cambió una clave ancla.*", "el ancla la siguió"))
}

fn negativas(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    let a = &m.ana;
    let e = Error::SinDerechos;
    detalle.push(niega(a.archivos(), e, &como_se_levanta("sistema"), "archivos del dueño")?);
    detalle.push(niega(a.usuarios(), e, &como_se_levanta("cuentas"), "usuarios del dueño")?);
    detalle.push(niega(a.recurso(TipoRecurso::Energia), e, &como_se_levanta("aparatos"), "recurso Energia")?);
    detalle.push(niega(a.recurso(TipoRecurso::VariablesEfi), e, &como_se_levanta("arranque"), "variables de UEFI")?);
    detalle.push(niega(a.recurso(TipoRecurso::Ancla), e, &como_se_levanta("base"), "recurso Ancla")?);
    detalle.push(niega(a.recurso(TipoRecurso::Raiz), e, "no se entrega nunca", "recurso raíz")?);
    let yo = Proceso::actual().en("ProcesoActual")?;
    detalle.push(niega(a.levantar_base(&yo, proteccion_base::REGISTROS), e, &como_se_levanta("base"), "la base")?);
    let discos = ok(a.discos(), "discos")?;
    let d = discos.iter().find(|d| d.arranque).ok_or_else(|| Falla::texto("no hay disco de arranque"))?;
    let mut bloque = [0u8; 512];
    let mut b = a.bloques(d, 0, d.bloques);
    exigir(b.leer(LIBRE, &mut bloque).is_err(), || String::from("ana leyó el disco en crudo"))?;
    let texto = b.ultimo_fallo().map(|f| f.texto).unwrap_or_default();
    exigir(texto.contains(&como_se_levanta("discos")), || format!("al leer dijo: {}", texto))?;
    exigir(b.escribir(LIBRE, &bloque).is_err(), || String::from("ana escribió el disco en crudo"))?;
    detalle.push(b.ultimo_fallo().map(|f| f.texto).unwrap_or_default());
    detalle.push(niega(a.montar(d.id, DATOS.0, 8, "/montado", "", true), e, &como_se_levanta("discos"), "montar")?);
    niega(a.desmontar("/montado"), e, &como_se_levanta("discos"), "desmontar")?;
    Ok(dice("intentó todo lo protegido sin super sudo", "cada negativa dice qué guarda, qué se puede romper y cómo se levanta"))
}

fn claves_malas(m: &mut Mundo) -> R {
    let a = &m.ana;
    let p = proteccion::DISCOS;
    let mala = b"no-es-la-llave";
    niega(a.levantar(p, 1, mala), Error::SinDerechos, "no es esa", "primera mala")?;
    niega(a.levantar(p, 1, mala), Error::SinDerechos, "no es esa", "segunda mala")?;
    niega(a.levantar(p, 1, mala), Error::SinDerechos, "espere 1 s", "tercera mala")?;
    niega(a.levantar(p, 1, CLAVE), Error::Ocupado, "demasiadas claves malas", "la buena durante la espera")?;
    niega(m.beto.levantar(p, 1, mala), Error::SinDerechos, "no es esa", "otra sesión no espera")?;
    hilo::dormir(Duracion::desde_ms(1_100));
    niega(a.levantar(p, 1, mala), Error::SinDerechos, "espere 2 s", "la espera se duplica")?;
    hilo::dormir(Duracion::desde_ms(2_100));
    ok(a.levantar(p, 1, CLAVE), "la buena después de la espera")?;
    ok(a.bajar(), "bajar")?;
    Ok(dice("probó claves malas en una sesión", "tres fallos, 1 s, luego 2 s; otra sesión no espera"))
}

fn levantar_heredar_bajar(m: &mut Mundo) -> R {
    let antes = ok(m.ana.conectar(), "conectar antes")?;
    ok(m.ana.levantar(proteccion::SISTEMA | proteccion::CUENTAS, 1, CLAVE), "levantar")?;
    let despues = ok(m.ana.conectar(), "conectar después")?;
    let e = ok(despues.estado(), "estado")?;
    let ahora = Instante::ahora().como_ns() as u64;
    exigir(e.levantadas == proteccion::SISTEMA | proteccion::CUENTAS && e.vence_ns > ahora && e.vence_ns <= ahora + 60_000_000_000, || {
        format!("la heredada dice {:?}", e)
    })?;
    exigir(ok(antes.estado(), "estado")?.levantadas == e.levantadas, || String::from("otra conexión de la misma sesión no lo tiene"))?;
    exigir(ok(m.beto.estado(), "estado")?.levantadas == 0, || String::from("beto tiene lo que levantó ana"))?;
    let abiertas = ok(m.sistema.verificar(proteccion::TODAS, Some(despues.0.canal())), "verificar una adjunta")?;
    exigir(abiertas == e.levantadas, || format!("VERIFICAR dio {:#x}", abiertas))?;
    exigir(ok(m.sistema.verificar(proteccion::TODAS, None), "verificar la propia")? == 0, || String::from("el sistema tiene abierto algo"))?;
    let archivos = ClienteArchivos::nuevo(ok(despues.archivos(), "archivos del dueño")?);
    otro(archivos.escribir_archivo("/sistema/prueba-ancla", b"con super sudo", 0o600), "escribir en /sistema")?;
    let usuarios = ClienteUsuarios::nuevo(ok(antes.usuarios(), "usuarios del dueño")?);
    exigir(otro(usuarios.yo(), "quién es")?.dueno, || String::from("la conexión con usuarios no es la del dueño"))?;
    ok(antes.bajar(), "bajar desde otra conexión de la sesión")?;
    exigir(ok(m.ana.estado(), "estado")?.levantadas == 0, || String::from("bajar no lo quitó de toda la sesión"))?;
    revocada(&archivos, "al bajar")?;
    exigir(usuarios.yo().is_err(), || String::from("la sesión del dueño sigue abierta tras bajar"))?;
    niega(despues.archivos(), Error::SinDerechos, "sistema", "pedir archivos después de bajar")?;
    Ok(dice("levantó, heredó, usó las conexiones del dueño y bajó", "todas las de la sesión lo pierden y las conexiones se revocan"))
}

fn vencer_y_configuracion(m: &mut Mundo) -> R {
    ok(m.beto.levantar_segundos(proteccion::SISTEMA, 1, CLAVE), "levantar un segundo")?;
    let c = ClienteArchivos::nuevo(ok(m.beto.archivos(), "archivos")?);
    otro(c.atributos("/sistema"), "usar la conexión")?;
    hilo::dormir(Duracion::desde_ms(1_300));
    revocada(&c, "al vencer, sin que nadie pida nada")?;
    exigir(ok(m.beto.estado(), "estado")?.levantadas == 0, || String::from("sigue levantado después de vencer"))?;
    // Una protección quitada en la configuración está abierta sin super sudo.
    ok(m.conf.fijar("ancla.sistema", "no", None), "fijar")?;
    esperar_puestas(&m.sistema, proteccion::TODAS & !proteccion::SISTEMA)?;
    let c = ClienteArchivos::nuevo(ok(m.beto.archivos(), "archivos sin super sudo")?);
    ok(m.conf.fijar("ancla.sistema", "si", None), "fijar")?;
    esperar_puestas(&m.sistema, proteccion::TODAS)?;
    revocada(&c, "al volver a poner la protección")?;
    Ok(dice("dejó vencer un segundo y quitó y puso una protección en la configuración", "en los dos casos la conexión queda revocada"))
}

fn recursos_y_base(m: &mut Mundo, ctx: &Ctx) -> R {
    ok(m.ana.levantar(proteccion::APARATOS, 1, CLAVE), "levantar aparatos")?;
    ok(m.ana.recurso(TipoRecurso::Energia), "recurso Energia")?;
    niega(m.ana.recurso(TipoRecurso::Ancla), Error::SinDerechos, "base", "Ancla con solo aparatos")?;
    niega(m.ana.recurso(TipoRecurso::Raiz), Error::SinDerechos, "nunca", "raíz")?;
    ok(m.ana.levantar(proteccion::BASE | proteccion::ARRANQUE, 1, CLAVE), "levantar base y arranque")?;
    ok(m.ana.recurso(TipoRecurso::VariablesEfi), "recurso VariablesEfi")?;
    ok(m.ana.recurso(TipoRecurso::Ancla), "recurso Ancla")?;
    let yo = Proceso::actual().en("ProcesoActual")?;
    ok(m.ana.levantar_base(&yo, proteccion_base::REGISTROS), "levantar la base de este proceso")?;
    let puesta = ctx.raiz()?.ancla_info(Some(&yo)).en("AnclaInfo")?.0;
    ok(m.ana.bajar(), "bajar")?;
    let despues = ctx.raiz()?.ancla_info(Some(&yo)).en("AnclaInfo")?.0;
    exigir(puesta == proteccion_base::REGISTROS && despues == 0, || format!("la base de este proceso: {:#x} y luego {:#x}", puesta, despues))?;
    Ok(dice("pidió recursos y levantó la base de este proceso", "nunca el raíz; al bajar, la base vuelve"))
}

fn disco_de(a: &Ancla, nombre: &str) -> Result<Disco, Falla> {
    let discos = ok(a.discos(), "discos")?;
    discos.iter().find(|d| d.nombre.ends_with(nombre)).cloned().ok_or_else(|| Falla::texto(format!("no está «{}»: {:?}", nombre, discos)))
}

/// Escribe un bloque y devuelve el fallo, si lo hubo.
fn escribir(a: &Ancla, d: &Disco, primero: u64, datos: &[u8]) -> RA<()> {
    let mut b = a.bloques(d, primero, (datos.len() / 512) as u64);
    b.escribir(0, datos)
        .and_then(|()| b.vaciar())
        .map_err(|e| b.ultimo_fallo().unwrap_or_else(|| Fallo::nuevo(Error::SinDerechos, format!("{:?}", e))))
}

fn discos(m: &mut Mundo) -> R {
    // Por si una prueba anterior se cortó con algo levantado.
    ok(m.ana.bajar(), "bajar")?;
    let arranque = disco_de(&m.ana, "arranque")?;
    let otro_usb = disco_de(&m.ana, "otro")?;
    let interno = disco_de(&m.ana, "INTERNO")?;
    let marcas = [&arranque, &otro_usb, &interno].map(|d| (d.arranque, d.interno));
    exigir(marcas == [(true, false), (false, false), (false, true)], || format!("{:?} {:?} {:?}", arranque, otro_usb, interno))?;
    // El dueño lee sin super sudo.
    let mut b = [0u8; 512];
    otro(m.dueno.bloques(&otro_usb, 0, 1).leer(0, &mut b).map_err(|e| format!("{:?}", e)), "el dueño lee")?;
    exigir(b == [0xA5; 512], || String::from("no leyó lo que hay en el otro disco"))?;
    let datos = [0x5Au8; 1024];
    let todos = [(&arranque, LIBRE), (&otro_usb, 100), (&interno, LIBRE)];
    for (d, libre) in todos {
        niega(escribir(&m.ana, d, libre, &datos), Error::SinDerechos, &como_se_levanta("discos"), &format!("escribir «{}» sin super sudo", d.nombre))?;
    }
    ok(m.ana.levantar(proteccion::DISCOS, 1, CLAVE), "levantar discos")?;
    for (d, libre) in todos {
        ok(escribir(&m.ana, d, libre, &datos), &format!("escribir en lo libre de «{}»", d.nombre))?;
        let mut leido = [0u8; 1024];
        otro(m.ana.bloques(d, libre, 2).leer(0, &mut leido).map_err(|e| format!("{:?}", e)), "releer")?;
        exigir(leido == datos, || format!("no se lee lo escrito en «{}»", d.nombre))?;
    }
    let arr = como_se_levanta("arranque");
    for d in [&arranque, &interno] {
        niega(escribir(&m.ana, d, EFI.0, &datos), Error::SinDerechos, &arr, "escribir en la partición EFI")?;
        niega(escribir(&m.ana, d, EFI.0 - 1, &datos), Error::SinDerechos, &arr, "escribir cruzando su principio")?;
        niega(escribir(&m.ana, d, EFI.1, &datos), Error::SinDerechos, &arr, "escribir cruzando su final")?;
    }
    ok(m.ana.levantar(proteccion::ARRANQUE, 1, CLAVE), "levantar arranque")?;
    for d in [&arranque, &interno] {
        ok(escribir(&m.ana, d, EFI.0, &datos), "escribir en la EFI con arranque")?;
    }
    // El otro se va y vuelve con el mismo id de `usb`: para el ancla es otro.
    m.reconectar.store(true, Ordering::SeqCst);
    ok(m.ana.discos(), "ver irse el disco")?;
    let vuelto = disco_de(&m.ana, "otro")?;
    exigir(vuelto.id != otro_usb.id, || format!("se repitió el id {}", vuelto.id))?;
    niega(escribir(&m.ana, &otro_usb, 100, &datos), Error::NoEncontrado, "ya se desconectó", "escribir en el que se fue")?;
    ok(escribir(&m.ana, &vuelto, 100, &datos), "escribir en el que volvió")?;
    ok(m.ana.bajar(), "bajar")?;
    Ok(dice("escribió en un USB de arranque, otro USB y un disco interno", "todos piden discos y las EFI además arranque; el que se desconecta deja de valer"))
}

fn montajes(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    ok(m.ana.bajar(), "bajar")?;
    otro(m.arch.crear_directorio("/montado", 0o755), "crear /montado")?;
    let arranque = disco_de(&m.ana, "arranque")?;
    let largo = DATOS.1 - DATOS.0 + 1;
    let dicho = ok(m.sistema.montar(arranque.id, DATOS.0, largo, "/montado", "", false), "el sistema monta sin super sudo")?;
    detalle.push(format!("montar dijo: {}", dicho));
    otro(m.arch.atributos("/montado/LEEME.TXT"), "leer lo montado")?;
    ok(m.ana.levantar(proteccion::DISCOS, 1, CLAVE), "levantar discos")?;
    let datos = [0u8; 512];
    niega(escribir(&m.ana, &arranque, DATOS.0 + 100, &datos), Error::Ocupado, "montado en «/montado»", "escribir sobre lo montado")?;
    niega(m.ana.montar(arranque.id, DATOS.0, 8, "/montado", "", true), Error::SinDerechos, &como_se_levanta("sistema"), "montar sobre lo del sistema")?;
    niega(m.ana.montar(arranque.id, LIBRE, 8, "/sistema/x", "", true), Error::SinDerechos, &como_se_levanta("sistema"), "montar en /sistema")?;
    niega(m.ana.montar(arranque.id, DATOS.0, 8, "/otro", "", true), Error::Ocupado, "montado", "montar dos veces lo mismo")?;
    niega(m.ana.desmontar("/montado"), Error::SinDerechos, &como_se_levanta("sistema"), "desmontar lo del sistema")?;
    ok(m.sistema.desmontar("/montado"), "el sistema desmonta")?;
    // Lo que se está escribiendo (sin vaciar) no se monta.
    let mut b = m.ana.bloques(&arranque, LIBRE, 8);
    otro(b.escribir(0, &datos).map_err(|e| format!("{:?}", e)), "escribir sin vaciar")?;
    niega(m.sistema.montar(arranque.id, LIBRE, 8, "/montado", "", true), Error::Ocupado, "sin vaciar", "montar lo que se escribe")?;
    otro(b.vaciar().map_err(|e| format!("{:?}", e)), "vaciar")?;
    match m.sistema.montar(arranque.id, LIBRE, 8, "/montado", "", true) {
        Err(f) if f.error != Error::Ocupado => detalle.push(format!("sin volumen que montar: {}", f)),
        otra => return Err(Falla::texto(format!("montar un tramo sin volumen: {:?}", otra))),
    }
    ok(escribir(&m.ana, &arranque, DATOS.0 + 100, &datos), "escribir lo ya desmontado")?;
    // El disco interno se monta igual, con super sudo.
    let interno = disco_de(&m.ana, "INTERNO")?;
    niega(m.beto.montar(interno.id, DATOS.0, largo, "/montado", "", false), Error::SinDerechos, &como_se_levanta("discos"), "montar sin super sudo")?;
    ok(m.ana.montar(interno.id, DATOS.0, largo, "/montado", "", false), "montar el interno con escritura")?;
    otro(m.arch.escribir_archivo("/montado/NUEVO.TXT", b"interno", 0o644), "escribir en el interno")?;
    ok(m.ana.desmontar("/montado"), "desmontar el interno")?;
    ok(m.ana.montar(interno.id, DATOS.0, largo, "/montado", "", true), "montarlo otra vez")?;
    let leido = otro(m.arch.leer_todo("/montado/NUEVO.TXT"), "releer del interno")?;
    exigir(leido == b"interno", || String::from("no quedó lo escrito en el interno"))?;
    ok(m.ana.desmontar("/montado"), "desmontar al final")?;
    ok(m.ana.bajar(), "bajar")?;
    Ok(dice("montó y desmontó por el ancla", "lo montado no se escribe y lo que se escribe no se monta"))
}

fn olvido_y_cambio(m: &mut Mundo, detalle: &mut Vec<String>) -> R {
    ok(m.ana.bajar(), "bajar")?;
    // Otra entrada de ana: al cerrarse su última conexión se olvida lo levantado.
    let u = entrar(&m.anonima, "ana", CLAVE_PERSONA)?;
    let a = de(&m.sistema, &u)?;
    ok(a.levantar(proteccion::DISCOS, 0, CLAVE), "levantar sin vencimiento")?;
    exigir(ok(m.ana.estado(), "estado")?.levantadas == 0, || String::from("lo de una entrada pasó a otra"))?;
    let e = ok(a.estado(), "estado")?;
    exigir(e.levantadas == proteccion::DISCOS && e.vence_ns == 0, || format!("{:?}", e))?;
    drop(a);
    hilo::dormir(Duracion::desde_ms(50));
    let a = de(&m.sistema, &u)?;
    exigir(ok(a.estado(), "estado")?.levantadas == 0, || String::from("la sesión cerrada conservó lo levantado"))?;
    ok(m.beto.cambiar(CLAVE, CLAVE_NUEVA), "cambiar la llave")?;
    niega(m.beto.levantar(proteccion::DISCOS, 1, CLAVE), Error::SinDerechos, "no es esa", "la vieja")?;
    ok(m.beto.levantar(proteccion::DISCOS, 1, CLAVE_NUEVA), "la nueva")?;
    ok(m.beto.bajar(), "bajar")?;
    let todo = ok(m.dueno.registro(), "registro del dueño")?;
    let de_ana = ok(m.ana.registro(), "registro de ana")?;
    for l in todo.iter().rev().take(4) {
        detalle.push(l.clone());
    }
    exigir(["levantó", "negado", "venció", "beto"].iter().all(|x| todo.iter().any(|l| l.contains(x))), || format!("al registro le falta algo: {:?}", todo))?;
    exigir(!de_ana.is_empty() && de_ana.iter().all(|l| l.contains(" · ana: ")), || String::from("ana ve lo de otros en el registro"))?;
    exigir(todo.iter().all(|l| !l.contains("la-llave") && !l.contains("otra-llave")), || String::from("el registro trae la clave"))?;
    Ok(dice("olvidó una sesión cerrada, cambió la llave y leyó el registro", format!("{} líneas; cada quien ve lo suyo", todo.len())))
}

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio) {
    informe.seccion("ancla y super sudo (con usb, disco y configuración simulados)");
    let mut mundo: Option<Mundo> = None;
    informe.probar("Lanzar archivos, usuarios y ancla con tres discos en memoria", || lanzar_todo(ctx, inicio, &mut mundo));
    let Some(mut m) = mundo else { return };
    informe.probar("Identidades; sin configuración todo está puesto y sin llave no se levanta nada", || al_principio(&mut m));
    informe.probar_con("Definir el super sudo: solo el dueño o el sistema; queda derivado", |d| definir(&mut m, d));
    informe.probar("Las claves ancla.* de la configuración, y sus cambios", || configuracion(&mut m));
    informe.probar_con("Cada negativa dice qué protege y cómo se levanta", |d| negativas(&mut m, d));
    informe.probar("Claves malas: espera creciente por sesión", || claves_malas(&mut m));
    informe.probar("Levantar, heredar, conexiones del dueño y bajar", || levantar_heredar_bajar(&mut m));
    informe.probar("Vencimiento y protecciones quitadas en la configuración", || vencer_y_configuracion(&mut m));
    informe.probar("Recursos derivados y protecciones de la base", || recursos_y_base(&mut m, ctx));
    informe.probar("Discos: USB e internos con super sudo; las particiones EFI piden arranque", || discos(&mut m));
    informe.probar_con("Montajes: ni escribir lo montado ni montar lo que se escribe", |d| montajes(&mut m, d));
    informe.probar_con("Sesión cerrada, cambio de la llave y registro", |d| olvido_y_cambio(&mut m, d));
    // Se termina todo: al cerrarse las conexiones acaban los tres hilos.
    let Mundo { lanzados, hilos, sistema, dueno, ana, beto, conf, arch, anonima, u_ana, u_beto, .. } = m;
    for l in lanzados.iter().rev() {
        let _ = l.proceso.terminar(0);
    }
    drop((sistema, dueno, ana, beto, conf, arch, anonima, u_ana, u_beto));
    informe.probar("Los servicios simulados terminan al cerrarse sus conexiones", || {
        for h in hilos {
            crate::apoyo::unir(h, 3_000)?;
        }
        Ok(dice("unió los tres hilos", "terminaron"))
    });
}
