//! Depuración por red: el transporte del depurador del núcleo entregado a
//! modo usuario y el programa `depuracion-red` que lo expone por UDP.
//!
//! Solo lo seguro, sin detener nunca la máquina:
//! - conecta el transporte (`DepuracionConectar`) y comprueba sus rechazos
//!   (otro transporte a la vez, modo desconocido, recurso de otra parte);
//! - le manda al depurador por el transporte, con la máquina en marcha,
//!   pedidos del protocolo de gdb (`qOffsets`, lectura de memoria `m` del
//!   código del núcleo dos veces, registros `g` y `?`) y comprueba cada
//!   respuesta: acuse `+`, suma de comprobación y contenido;
//! - lo suelta y lo vuelve a conectar;
//! - el protocolo de paquetes numerados sobre UDP (`depuracion_red::protocolo`)
//!   en este mismo proceso, con pérdidas, repeticiones y desorden simulados;
//! - lanza `depuracion-red` y comprueba que tomó el transporte y abrió el
//!   socket UDP del puerto elegido.
//!
//! Ningún pedido pone puntos de parada ni pide Ctrl-C, `c` o `s`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::entrada::ProgramaInicial;
use nv::interfaz::{TipoRecurso, modo_depurador, papel};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Recurso, TransporteDepuracion};

use depuracion_red::protocolo::{self, Cabecera, Extremo, MAX_CARGA, PUERTO, tipo};
use depuracion_red::{ARCHIVO, entrega, leer_estado};
use red::{Cliente, ErrorRed};

use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::pruebas::red::Prueba as PruebaRed;

/// Cuánto se espera la respuesta del depurador a un pedido.
const ESPERA_RESPUESTA_MS: u64 = 2000;
/// Cuánto se espera a que `depuracion-red` avise que quedó listo.
const ESPERA_LISTO_MS: u64 = 5000;
/// Bytes que se leen del código del núcleo.
const BYTES_LEIDOS: usize = 16;
/// Registros de la respuesta a `g`: 16 generales y rip de 8 bytes, y siete de 4.
const HEX_REGISTROS: usize = 17 * 16 + 7 * 8;
/// Mitad alta del espacio de direcciones (núcleo).
const MITAD_ALTA: u64 = 0xffff_8000_0000_0000;

/// Lo que queda vivo de esta sección: el programa corriendo.
pub struct Prueba {
    _lanzado: Lanzado,
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    red: Option<&PruebaRed>,
) -> Option<Prueba> {
    informe.seccion("depuración por red (transporte del depurador en modo usuario)");
    let mut transporte: Option<TransporteDepuracion> = None;
    informe.probar("Conectar el transporte (DepuracionConectar) y sus rechazos", || conectar(ctx, &mut transporte));
    if let Some(t) = transporte.as_ref() {
        informe.probar_con("Pedidos por el transporte sin detener la máquina: qOffsets, memoria (m), registros (g) y ?", |detalle| {
            pedidos(t, detalle)
        });
    }
    informe.probar("Soltar el transporte y volver a conectarlo", || reconectar(ctx, transporte.take()));
    informe.probar("Protocolo UDP: secuencias, acuses y reenvío con pérdidas simuladas", protocolo_simulado);
    informe.probar("Protocolo UDP: datagramas que se rechazan", rechazos_de_formato);
    let Some(red) = red else {
        informe.probar("Lanzar depuracion-red", || {
            Err(Falla::texto("no hay servicio de red (su sección falló): depuracion-red no tiene con qué abrir el socket"))
        });
        return None;
    };
    let mut lanzado: Option<Lanzado> = None;
    informe.probar("Lanzar depuracion-red: toma el transporte y abre el socket UDP del puerto elegido", || {
        lanzar_programa(ctx, programas, red.cliente(), &mut lanzado)
    });
    lanzado.map(|l| Prueba { _lanzado: l })
}

/// El recurso de depuración, derivado del raíz.
fn recurso(ctx: &Ctx) -> Result<Recurso, Falla> {
    ctx.raiz()?.derivar(TipoRecurso::Depuracion).en("RecursoDerivar(Depuracion)")
}

fn esperar_error<T>(resultado: Result<T, Error>, esperado: Error, que: &str) -> Result<(), Falla> {
    match resultado {
        Err(e) if e == esperado => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba {} y dio {}", que, esperado.nombre(), e.nombre()))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba {} y salió bien", que, esperado.nombre()))),
    }
}

fn conectar(ctx: &Ctx, salida: &mut Option<TransporteDepuracion>) -> R {
    let recurso = recurso(ctx)?;
    esperar_error(recurso.depuracion_conectar(7).map(|_| ()), Error::ArgumentoInvalido, "DepuracionConectar(modo 7)")?;
    let otra_parte = ctx.raiz()?.derivar(TipoRecurso::Estadisticas).en("RecursoDerivar(Estadisticas)")?;
    esperar_error(
        otra_parte.depuracion_conectar(modo_depurador::GDB).map(|_| ()),
        Error::SinDerechos,
        "DepuracionConectar con un recurso de estadísticas",
    )?;
    let transporte = recurso.depuracion_conectar(modo_depurador::GDB).en("DepuracionConectar(gdb)")?;
    esperar_error(
        recurso.depuracion_conectar(modo_depurador::MONITOR).map(|_| ()),
        Error::YaExiste,
        "un segundo DepuracionConectar",
    )?;
    let tipo = transporte.tipo().en("ManijaInfo(transporte)")?;
    exigir(tipo == TransporteDepuracion::TIPO, || format!("el transporte es de tipo {:?}", tipo))?;
    *salida = Some(transporte);
    Ok(dice(
        "conectó el transporte con protocolo gdb; rechazó el modo 7 (ArgumentoInvalido), un recurso de estadísticas (SinDerechos) y un segundo transporte (YaExiste)",
        "objeto TransporteDepuracion",
    ))
}

/// Paquete del protocolo de gdb: `$datos#suma`.
fn paquete(datos: &str) -> Vec<u8> {
    let suma = datos.bytes().fold(0u8, |s, b| s.wrapping_add(b));
    let mut p = Vec::with_capacity(datos.len() + 4);
    p.push(b'$');
    p.extend_from_slice(datos.as_bytes());
    p.extend_from_slice(format!("#{:02x}", suma).as_bytes());
    p
}

/// Manda un pedido y espera la respuesta. Exige el acuse `+` antes del
/// paquete y la suma correcta; devuelve los datos.
fn pedir(t: &TransporteDepuracion, datos: &str) -> Result<String, Falla> {
    let mut pendiente = paquete(datos);
    let mut recibido: Vec<u8> = Vec::new();
    let mut bufer = vec![0u8; 8192];
    let inicio = Instante::ahora();
    loop {
        let (escritos, tomados) = t.intercambiar(&pendiente, &mut bufer, 20_000_000).en("DepuracionIntercambiar")?;
        pendiente.drain(..tomados);
        recibido.extend_from_slice(&bufer[..escritos]);
        if let Some(respuesta) = respuesta_completa(&recibido)? {
            return Ok(respuesta);
        }
        if inicio.transcurrido() > Duracion::desde_ms(ESPERA_RESPUESTA_MS) {
            return Err(Falla::texto(format!(
                "«{}»: sin respuesta completa en {} ms (llegó: {:?})",
                datos,
                ESPERA_RESPUESTA_MS,
                String::from_utf8_lossy(&recibido)
            )));
        }
    }
}

/// Si `bytes` tiene el acuse y un paquete completo, sus datos.
fn respuesta_completa(bytes: &[u8]) -> Result<Option<String>, Falla> {
    let Some(&primero) = bytes.first() else {
        return Ok(None);
    };
    match primero {
        b'+' => {}
        b'-' => return Err(Falla::texto("el depurador rechazó la suma del pedido (-)")),
        otro => return Err(Falla::texto(format!("se esperaba el acuse «+» y llegó {:#04x}", otro))),
    }
    let Some(inicio) = bytes.iter().position(|&b| b == b'$') else {
        return Ok(None);
    };
    let Some(numeral) = bytes[inicio..].iter().position(|&b| b == b'#').map(|p| inicio + p) else {
        return Ok(None);
    };
    if bytes.len() < numeral + 3 {
        return Ok(None);
    }
    let datos = &bytes[inicio + 1..numeral];
    let suma = datos.iter().fold(0u8, |s, &b| s.wrapping_add(b));
    let llegada = core::str::from_utf8(&bytes[numeral + 1..numeral + 3]).ok().and_then(|t| u8::from_str_radix(t, 16).ok());
    exigir(llegada == Some(suma), || format!("suma de la respuesta {:?}, calculada {:02x}", llegada, suma))?;
    Ok(Some(String::from_utf8_lossy(datos).into_owned()))
}

/// Valor little endian de `bytes` pares hexadecimales; `None` si alguno es `xx`.
fn valor_le(texto: &str) -> Option<u64> {
    let mut valor = 0u64;
    for (i, par) in texto.as_bytes().chunks(2).enumerate() {
        let byte = u8::from_str_radix(core::str::from_utf8(par).ok()?, 16).ok()?;
        valor |= u64::from(byte) << (8 * i);
    }
    Some(valor)
}

fn pedidos(t: &TransporteDepuracion, detalle: &mut Vec<String>) -> R {
    let inicio = Instante::ahora();
    // Dirección de carga del núcleo.
    let offsets = pedir(t, "qOffsets")?;
    detalle.push(format!("qOffsets → {}", offsets));
    let base = offsets
        .strip_prefix("Text=")
        .and_then(|r| r.split(';').next())
        .and_then(|h| u64::from_str_radix(h, 16).ok())
        .ok_or_else(|| Falla::texto(format!("qOffsets no trae Text=: {}", offsets)))?;
    exigir(base >= MITAD_ALTA, || format!("el núcleo estaría cargado en {:#x}, fuera de la mitad alta", base))?;

    // Registros de la CPU que atiende, en este momento.
    let registros = pedir(t, "g")?;
    exigir(registros.len() == HEX_REGISTROS, || {
        format!("«g» devolvió {} caracteres (se esperaban {})", registros.len(), HEX_REGISTROS)
    })?;
    exigir(&registros[..16] == "xxxxxxxxxxxxxxxx", || {
        format!("rax debía estar «no disponible» con la máquina en marcha y vino {}", &registros[..16])
    })?;
    let rsp = valor_le(&registros[7 * 16..8 * 16]).ok_or_else(|| Falla::texto("rsp no disponible"))?;
    let rip = valor_le(&registros[16 * 16..17 * 16]).ok_or_else(|| Falla::texto("rip no disponible"))?;
    let cs = valor_le(&registros[17 * 16 + 8..17 * 16 + 16]).ok_or_else(|| Falla::texto("cs no disponible"))?;
    exigir(rip >= MITAD_ALTA && rsp >= MITAD_ALTA, || {
        format!("rip {:#x} y rsp {:#x} debían ser del núcleo (dentro de la llamada del transporte)", rip, rsp)
    })?;
    exigir(cs & 3 == 0, || format!("cs {:#x} no es de anillo 0", cs))?;
    detalle.push(format!("g → rip {:#x}, rsp {:#x}, cs {:#x}; los generales «no disponibles»", rip, rsp, cs));

    // Memoria: el código del núcleo en `rip` (es de solo lectura: dos
    // lecturas dan lo mismo).
    exigir(rip >= base, || format!("rip {:#x} está antes de la base del núcleo {:#x}", rip, base))?;
    let pedido_m = format!("m{:x},{:x}", rip, BYTES_LEIDOS);
    let memoria = pedir(t, &pedido_m)?;
    exigir(memoria.len() == 2 * BYTES_LEIDOS && memoria.bytes().all(|b| b.is_ascii_hexdigit()), || {
        format!("«{}» devolvió «{}» (se esperaban {} hexadecimales)", pedido_m, memoria, 2 * BYTES_LEIDOS)
    })?;
    let otra_vez = pedir(t, &pedido_m)?;
    exigir(otra_vez == memoria, || format!("dos lecturas del código del núcleo dieron «{}» y «{}»", memoria, otra_vez))?;
    detalle.push(format!("{} → {}", pedido_m, memoria));
    let invalida = pedir(t, "m10,8")?;
    exigir(invalida.starts_with('E'), || format!("leer la dirección 0x10 (de usuario) devolvió «{}» y no un error", invalida))?;

    let estado = pedir(t, "?")?;
    exigir(estado.starts_with("T00"), || format!("«?» con la máquina en marcha devolvió «{}» (se esperaba T00…)", estado))?;
    detalle.push(format!("? → {}", estado));
    let hilos = pedir(t, "qfThreadInfo")?;
    exigir(hilos.starts_with('m'), || format!("qfThreadInfo devolvió «{}»", hilos))?;
    detalle.push(format!("qfThreadInfo → {}", hilos));
    Ok(dice(
        "pidió qOffsets, m (dos veces y una dirección de usuario), g, ? y qfThreadInfo por el transporte; cada respuesta con acuse y suma correctos",
        format!("núcleo en {:#x}; rip {:#x}; todo en {}", base, rip, inicio.transcurrido()),
    ))
}

fn reconectar(ctx: &Ctx, transporte: Option<TransporteDepuracion>) -> R {
    drop(transporte);
    let recurso = recurso(ctx)?;
    let otro = recurso.depuracion_conectar(modo_depurador::MONITOR).en("DepuracionConectar tras soltar el anterior")?;
    drop(otro);
    let tercero = recurso.depuracion_conectar(modo_depurador::GDB).en("DepuracionConectar tras soltar el segundo")?;
    drop(tercero);
    Ok(dice("soltó el transporte y lo volvió a conectar dos veces (monitor y gdb)", "cada manija cerrada lo desconecta"))
}

/// Pasa datagramas de un extremo a otro, perdiendo uno de cada `perder`,
/// repitiendo uno de cada `repetir` e invirtiendo el orden de cada par.
struct Medio {
    cuenta: u64,
    perder: u64,
    repetir: u64,
    perdidos: u64,
}

impl Medio {
    fn pasar(&mut self, datagramas: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        let mut salen = Vec::new();
        for d in datagramas {
            self.cuenta += 1;
            if self.cuenta % self.perder == 0 {
                self.perdidos += 1;
                continue;
            }
            if self.cuenta % self.repetir == 0 {
                salen.push(d.clone());
            }
            salen.push(d);
        }
        for par in salen.chunks_mut(2) {
            par.reverse();
        }
        salen
    }
}

fn entregar(extremo: &mut Extremo, datagramas: Vec<Vec<u8>>, ahora: u64, recibido: &mut Vec<u8>) -> Result<(), Falla> {
    for d in datagramas {
        let (cabecera, carga) =
            protocolo::leer(&d).map_err(|e| Falla::texto(format!("un datagrama propio no se entiende: {}", e.texto())))?;
        extremo.recibir(&cabecera, carga, ahora, recibido);
    }
    Ok(())
}

fn protocolo_simulado() -> R {
    let sesion = 0x5eed_0001;
    let mut a = Extremo::nuevo(sesion);
    let mut b = Extremo::nuevo(sesion);
    let de_a: Vec<u8> = (0..20_000u32).map(|i| (i * 7 + i / 251) as u8).collect();
    let de_b: Vec<u8> = (0..5_000u32).map(|i| (i * 13 + 5) as u8).collect();
    a.encolar(&de_a);
    b.encolar(&de_b);
    let mut medio_ab = Medio { cuenta: 0, perder: 4, repetir: 7, perdidos: 0 };
    let mut medio_ba = Medio { cuenta: 0, perder: 5, repetir: 3, perdidos: 0 };
    let (mut en_b, mut en_a) = (Vec::new(), Vec::new());
    let mut ahora: u64 = 0;
    let mut vueltas = 0u32;
    while (en_b.len() < de_a.len() || en_a.len() < de_b.len()) && vueltas < 10_000 {
        vueltas += 1;
        let mut salen_a = Vec::new();
        a.salientes(ahora, |d| salen_a.push(d));
        let mut salen_b = Vec::new();
        b.salientes(ahora, |d| salen_b.push(d));
        entregar(&mut b, medio_ab.pasar(salen_a), ahora, &mut en_b)?;
        entregar(&mut a, medio_ba.pasar(salen_b), ahora, &mut en_a)?;
        ahora += 50_000_000;
        exigir(!a.agotado() && !b.agotado(), || format!("un extremo se dio por perdido en la vuelta {}", vueltas))?;
    }
    exigir(en_b == de_a, || format!("a → b: llegaron {} de {} bytes o en otro orden", en_b.len(), de_a.len()))?;
    exigir(en_a == de_b, || format!("b → a: llegaron {} de {} bytes o en otro orden", en_a.len(), de_b.len()))?;
    // Al final todo queda confirmado.
    for _ in 0..200 {
        let mut salen_a = Vec::new();
        a.salientes(ahora, |d| salen_a.push(d));
        let mut salen_b = Vec::new();
        b.salientes(ahora, |d| salen_b.push(d));
        entregar(&mut b, salen_a, ahora, &mut en_b)?;
        entregar(&mut a, salen_b, ahora, &mut en_a)?;
        ahora += 50_000_000;
        if a.en_vuelo() == 0 && b.en_vuelo() == 0 {
            break;
        }
    }
    exigir(a.en_vuelo() == 0 && b.en_vuelo() == 0, || {
        format!("quedaron bytes sin acuse: {} en a, {} en b", a.en_vuelo(), b.en_vuelo())
    })?;
    exigir(en_b.len() == de_a.len() && en_a.len() == de_b.len(), || String::from("llegaron bytes de más al confirmar"))?;
    let (ca, cb) = (a.cuentas(), b.cuentas());
    Ok(dice(
        format!(
            "{} y {} bytes en los dos sentidos, en orden, con {} y {} datagramas perdidos, repetidos y en desorden",
            de_a.len(),
            de_b.len(),
            medio_ab.perdidos,
            medio_ba.perdidos
        ),
        format!(
            "{} vueltas; a: {} paquetes, {} reenviados; b: {} paquetes, {} reenviados, {} descartados",
            vueltas, ca.paquetes_enviados, ca.paquetes_reenviados, cb.paquetes_enviados, cb.paquetes_reenviados, cb.paquetes_descartados
        ),
    ))
}

fn rechazos_de_formato() -> R {
    let bueno = protocolo::armar(&Cabecera { tipo: tipo::DATOS, sesion: 9, secuencia: 3, acuse: 4 }, b"hola");
    let (c, carga) = protocolo::leer(&bueno).map_err(|e| Falla::texto(e.texto()))?;
    exigir(c.tipo == tipo::DATOS && c.sesion == 9 && c.secuencia == 3 && c.acuse == 4 && carga == b"hola", || {
        format!("ida y vuelta de la cabecera: {:?}", c)
    })?;
    exigir(protocolo::leer(&bueno[..10]).is_err(), || String::from("aceptó un datagrama corto"))?;
    let mut magia = bueno.clone();
    magia[0] = b'X';
    exigir(protocolo::leer(&magia).is_err(), || String::from("aceptó otra magia"))?;
    let mut version = bueno.clone();
    version[4] = 99;
    exigir(protocolo::leer(&version).is_err(), || String::from("aceptó otra versión"))?;
    let mut largo = bueno.clone();
    largo.push(0);
    exigir(protocolo::leer(&largo).is_err(), || String::from("aceptó un largo que no coincide"))?;
    let grande = protocolo::armar(&Cabecera { tipo: tipo::DATOS, ..Cabecera::default() }, &[0u8; MAX_CARGA + 100]);
    exigir(grande.len() == protocolo::CABECERA + MAX_CARGA, || format!("armó {} bytes", grande.len()))?;
    // Un extremo ignora lo de otra sesión.
    let mut e = Extremo::nuevo(1);
    let mut recibido = Vec::new();
    e.recibir(&Cabecera { tipo: tipo::DATOS, sesion: 2, secuencia: 0, acuse: 0 }, b"ajeno", 0, &mut recibido);
    exigir(recibido.is_empty(), || String::from("un extremo aceptó datos de otra sesión"))?;
    Ok(dice("cabecera de ida y vuelta; rechazó corto, otra magia, otra versión y largo que no coincide; recortó la carga a MAX_CARGA; ignoró otra sesión", format!("{} bytes de cabecera", protocolo::CABECERA)))
}

fn lanzar_programa(ctx: &Ctx, programas: &[ProgramaInicial], cliente: &Cliente, salida: &mut Option<Lanzado>) -> R {
    let programa = programas
        .iter()
        .find(|p| p.nombre == ARCHIVO)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", ARCHIVO), Error::NoEncontrado))?;
    let largo = programa.memoria.tamano().en("MemoriaTamano")?;
    let red = cliente.conectar_canal().map_err(|e| falla_red("red: CONECTAR", e))?;
    let (estado, estado_suyo) = Canal::crear().en("CanalCrear")?;
    let entregas = vec![
        Entrega { manija: red.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(entrega::RED) },
        Entrega {
            manija: recurso(ctx)?.en_manija(),
            papel: papel::RECURSO,
            indice: TipoRecurso::Depuracion as u32,
            nombre: String::from(entrega::DEPURACION),
        },
        Entrega { manija: estado_suyo.en_manija(), papel: papel::CANAL, indice: 1, nombre: String::from(entrega::ESTADO) },
    ];
    let inicio = Instante::ahora();
    let archivo = Archivo { nombre: ARCHIVO, memoria: &programa.memoria, desplazamiento: 0, largo };
    let lanzado = lanzar(ctx.grupo()?, "depuracion-red", &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    let mensaje = estado
        .esperar_mensaje(Instante::ahora().mas(Duracion::desde_ms(ESPERA_LISTO_MS)).plazo())
        .en("esperar el aviso de depuracion-red")?;
    let (codigo, puerto) =
        leer_estado(&mensaje.datos).ok_or_else(|| Falla::texto(format!("aviso de {} bytes", mensaje.datos.len())))?;
    let listo = inicio.transcurrido();
    exigir(codigo == 0, || format!("depuracion-red no arrancó: error {} (ver su línea en la pantalla)", codigo))?;
    exigir(puerto == PUERTO, || format!("escucha en el puerto {} y no en {}", puerto, PUERTO))?;
    // El transporte es suyo: otro se rechaza.
    match recurso(ctx)?.depuracion_conectar(modo_depurador::GDB) {
        Err(Error::YaExiste) => {}
        Err(e) => return Err(Falla::con_error("DepuracionConectar con depuracion-red corriendo", e)),
        Ok(_) => return Err(Falla::texto("se pudo conectar otro transporte: depuracion-red no tiene el suyo")),
    }
    // El puerto es suyo: abrirlo otra vez se rechaza.
    match cliente.abrir_udp(PUERTO, 0) {
        Err(ErrorRed::PuertoOcupado) => {}
        Err(e) => return Err(falla_red("red: ABRIR_UDP del puerto de depuracion-red", e)),
        Ok(socket) => {
            let _ = cliente.cerrar_udp(socket);
            return Err(Falla::texto(format!("el puerto {} estaba libre: depuracion-red no abrió su socket", PUERTO)));
        }
    }
    let info = lanzado.proceso.info_proceso().en("ProcesoInfo(depuracion-red)")?;
    exigir(info.terminado == 0, || format!("depuracion-red terminó con código {}", info.codigo_salida))?;
    let id = lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
    *salida = Some(lanzado);
    Ok(dice(
        "lanzó depuracion-red con la conexión a red y el recurso Depuracion; avisó listo, el transporte y el puerto UDP quedaron suyos (YaExiste, PuertoOcupado)",
        format!("proceso {}; listo en {}; UDP {}", id, listo, PUERTO),
    ))
}

fn falla_red(que: &str, e: ErrorRed) -> Falla {
    match e {
        ErrorRed::Sistema(s) => Falla::con_error(que, s),
        otro => Falla::texto(format!("{}: {}", que, otro)),
    }
}
