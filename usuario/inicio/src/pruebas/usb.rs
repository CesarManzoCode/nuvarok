//! USB en modo usuario: lanza el servicio `usb` del paquete de arranque con
//! `biblioteca::lanzar`, le da una conexión con el administrador de aparatos
//! (de ahí sale cada controlador xHCI) y le pide el árbol USB, su registro y,
//! durante unos segundos, las teclas y los movimientos del ratón que llegan.
//!
//! No escribe en ningún disco ni en ningún aparato de almacenamiento. El servicio queda
//! corriendo hasta el final.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::consola::color;
use nv::entrada::ProgramaInicial;
use nv::interfaz::papel;
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, println};
use usb::{
    Cliente, EntradaUsb, NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR, NOMBRE_CANAL_RED, estado_tecla, mascara, nombre_clase,
    nombre_tecla, nombre_velocidad, tipo_entrada, tipo_evento,
};

use super::administrador::Prueba as Administrador;
use super::red::Prueba as PruebaRed;
use crate::apoyo::plazo_ms;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

/// Nombre del archivo del servicio en el paquete de arranque.
const ARCHIVO: &str = "usb.elf";
/// Cuánto se espera a que la enumeración de los puertos se asiente.
const ESPERA_ENUMERACION_S: u64 = 12;
/// Cuánto se muestran las teclas y los movimientos que llegan.
const ESPERA_ENTRADA_S: u64 = 10;
/// Líneas del registro del servicio que se muestran.
const LINEAS_REGISTRO: usize = 60;

/// Lo que queda vivo de esta sección.
pub struct Prueba {
    _lanzado: Lanzado,
    cliente: Cliente,
}

impl Prueba {
    /// La conexión de esta sección con el servicio (la usan las pruebas del
    /// celular por RNDIS).
    pub fn cliente(&self) -> &Cliente {
        &self.cliente
    }
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&Administrador>,
    red: Option<&PruebaRed>,
) -> Option<Prueba> {
    informe.seccion("USB (servicio en modo usuario)");
    let mut lanzamiento: Option<(Lanzado, Cliente)> = None;
    informe.probar("Lanzar el servicio USB (xHCI en modo usuario, con DMA por la IOMMU)", || {
        lanzar_servicio(ctx, programas, administrador, red, &mut lanzamiento)
    });
    let (lanzado, mut cliente) = lanzamiento?;
    cliente.espera = Duracion::desde_s(20);
    let prueba = Prueba { _lanzado: lanzado, cliente };

    let mut arbol: Vec<EntradaUsb> = Vec::new();
    informe.probar_con("Árbol USB: controladores, concentradores y aparatos (LISTAR)", |detalle| {
        listar(&prueba, &mut arbol, detalle)
    });
    informe.probar_con("Registro del servicio USB (REGISTRO)", |detalle| registro(&prueba, detalle));
    informe.probar_con("Entrada USB en vivo: teclas, ratón y conexiones", |detalle| entrada(&prueba, detalle));
    Some(prueba)
}

fn lanzar_servicio(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&Administrador>,
    red: Option<&PruebaRed>,
    salida: &mut Option<(Lanzado, Cliente)>,
) -> R {
    let administrador = administrador.ok_or_else(|| Falla::texto("el administrador de aparatos no está corriendo: el servicio USB no puede pedirle los controladores"))?;
    let programa = programas
        .iter()
        .find(|p| p.nombre == ARCHIVO)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", ARCHIVO), Error::NoEncontrado))?;
    let largo = programa.memoria.tamano().en("MemoriaTamano")?;
    let conexion = administrador.conectar()?.en_canal();
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let mut entregas = vec![
        Entrega {
            manija: conexion.en_manija(),
            papel: papel::CANAL,
            indice: 0,
            nombre: String::from(NOMBRE_CANAL_ADMINISTRADOR),
        },
        Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: 1, nombre: String::from(NOMBRE_CANAL) },
    ];
    // La conexión con `red` es opcional: sin ella las interfaces RNDIS se listan y no se registran.
    let con_red = match red {
        Some(r) => {
            let canal = r.conectar_canal()?;
            entregas.push(Entrega { manija: canal.en_manija(), papel: papel::CANAL, indice: 2, nombre: String::from(NOMBRE_CANAL_RED) });
            true
        }
        None => false,
    };
    let inicio = Instante::ahora();
    let archivo = Archivo { nombre: ARCHIVO, memoria: &programa.memoria, desplazamiento: 0, largo };
    let lanzado = lanzar(ctx.grupo()?, "usb", &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    let tardo = inicio.transcurrido();
    let id = lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
    let medido = format!(
        "proceso {} cargado en {:#x} (entrada {:#x}) en {}; {} KiB de ELF; {}",
        id,
        lanzado.cargado.base,
        lanzado.cargado.entrada,
        tardo,
        largo / 1024,
        if con_red { "con conexión al servicio red" } else { "sin servicio red: las interfaces RNDIS no se registran" }
    );
    *salida = Some((lanzado, Cliente::nuevo(nuestro)));
    Ok(dice(
        "cargó usb.elf con su mensaje inicial (conexión con el administrador, canal del servicio y conexión con red) y lo arrancó",
        medido,
    ))
}

/// Una línea del árbol: sangría por nivel, ids, clase, velocidad y quién lo atiende.
fn linea(e: &EntradaUsb) -> String {
    if e.es_controlador() {
        return format!(
            "{} controlador xHCI {:04x}:{:04x}, {} puertos raíz, {} ({})",
            e.aparato(),
            e.fabricante,
            e.producto,
            e.puertos,
            e.producto_texto(),
            e.manejador()
        );
    }
    let sangria = "  ".repeat(usize::from(e.nivel));
    let mut texto = format!(
        "{}{} {:04x}:{:04x} {} · {} · USB {:x}.{:02x}",
        sangria,
        if e.tipo == tipo_entrada::CONCENTRADOR { "concentrador" } else { "aparato" },
        e.fabricante,
        e.producto,
        nombre_clase(e.clase),
        nombre_velocidad(e.velocidad),
        e.bcd_usb >> 8,
        e.bcd_usb & 0xff
    );
    if e.tipo == tipo_entrada::CONCENTRADOR {
        texto.push_str(&format!(" · {} puertos", e.puertos));
    }
    texto.push_str(&format!(" · puerto raíz {}, ruta {:#x}", e.puerto_raiz, e.ruta));
    if !e.producto_texto().is_empty() {
        texto.push_str(&format!(" · «{}»", e.producto_texto()));
    }
    if !e.fabricante_texto().is_empty() {
        texto.push_str(&format!(" de «{}»", e.fabricante_texto()));
    }
    let mut interfaces = String::new();
    for r in e.resumen.iter().take(usize::from(e.interfaces).min(e.resumen.len())) {
        interfaces.push_str(&format!(
            " {:02x}/{:02x}/{:02x}{}",
            r.clase,
            r.subclase,
            r.protocolo,
            if r.atendida != 0 { "*" } else { "" }
        ));
    }
    if e.interfaces > 0 {
        texto.push_str(&format!(" · {} interfaces{}", e.interfaces, interfaces));
    }
    if !e.manejador().is_empty() {
        texto.push_str(&format!(" · atendido por {}", e.manejador()));
    }
    texto
}

fn listar(prueba: &Prueba, arbol: &mut Vec<EntradaUsb>, detalle: &mut Vec<String>) -> R {
    let inicio = Instante::ahora();
    let limite = inicio.mas(Duracion::desde_s(ESPERA_ENUMERACION_S));
    // Se vuelve a pedir hasta que el árbol deje de cambiar: los puertos se
    // enumeran mientras tanto.
    let mut anterior = (0usize, 0u64);
    let mut estable = 0;
    let (lista, generacion) = loop {
        nv::hilo::dormir(Duracion::desde_ms(1000));
        let (lista, generacion) = prueba.cliente.listar().en("usb: LISTAR")?;
        let controladores = lista.iter().filter(|e| e.es_controlador()).count();
        let actual = (lista.len(), generacion);
        if controladores > 0 && actual == anterior {
            estable += 1;
        } else {
            estable = 0;
        }
        anterior = actual;
        if (controladores > 0 && estable >= 2 && inicio.transcurrido() >= Duracion::desde_s(3)) || limite.vencido() {
            break (lista, generacion);
        }
    };
    let tardo = inicio.transcurrido();
    let controladores = lista.iter().filter(|e| e.es_controlador()).count();
    let concentradores = lista.iter().filter(|e| e.tipo == tipo_entrada::CONCENTRADOR).count();
    let aparatos = lista.iter().filter(|e| !e.es_controlador()).count();
    for e in &lista {
        detalle.push(linea(e));
    }
    let mut hid_sin_manejador = Vec::new();
    for e in lista.iter().filter(|e| !e.es_controlador()) {
        let hid = e.resumen.iter().take(usize::from(e.interfaces).min(e.resumen.len())).any(|r| r.clase == 3 && r.atendida == 0);
        if hid {
            hid_sin_manejador.push(format!("{:04x}:{:04x}", e.fabricante, e.producto));
        }
    }
    *arbol = lista;
    exigir(controladores > 0, || {
        String::from("el servicio no tiene ningún controlador xHCI (mire el registro: por qué no se entregó o no arrancó cada uno)")
    })?;
    exigir(hid_sin_manejador.is_empty(), || {
        format!("interfaces HID sin manejador en {}", hid_sin_manejador.join(", "))
    })?;
    Ok(dice(
        "pidió el árbol al servicio hasta que dejó de cambiar",
        format!(
            "{} controladores, {} concentradores y {} aparatos en total {} (generación {}); «*» marca la interfaz atendida",
            controladores, concentradores, aparatos - concentradores, tardo, generacion
        ),
    ))
}

fn registro(prueba: &Prueba, detalle: &mut Vec<String>) -> R {
    let (lineas, siguiente) = prueba.cliente.registro(0).en("usb: REGISTRO")?;
    let errores: Vec<&String> = lineas.iter().filter(|l| l.starts_with("ERROR")).collect();
    let desde = lineas.len().saturating_sub(LINEAS_REGISTRO);
    if desde > 0 {
        detalle.push(format!("(se muestran las últimas {} de {} líneas)", LINEAS_REGISTRO, lineas.len()));
    }
    for l in &lineas[desde..] {
        detalle.push(l.clone());
    }
    if !errores.is_empty() {
        // Todos los errores completos, aunque no estén entre las últimas líneas.
        let mut texto = format!("{} errores en el registro del servicio:", errores.len());
        for e in &errores {
            texto.push_str("\n      ");
            texto.push_str(e);
        }
        return Err(Falla::texto(texto));
    }
    Ok(dice("leyó el registro del servicio", format!("{} líneas, ningún error (siguiente {})", lineas.len(), siguiente)))
}

fn entrada(prueba: &Prueba, detalle: &mut Vec<String>) -> R {
    let suscripcion = prueba.cliente.suscribir(mascara::TODO).en("usb: SUSCRIBIR")?;
    println!();
    println!(
        "    {}>>> durante {} s: mueva el ratón y escriba en el teclado USB; aquí salen las teclas y los movimientos que llegan <<<{}",
        color::AMARILLO_VIVO,
        ESPERA_ENTRADA_S,
        color::REINICIAR
    );
    let fin = Instante::ahora().mas(Duracion::desde_s(ESPERA_ENTRADA_S));
    let (mut teclas, mut movimientos, mut botones, mut conexiones, mut resincronizados) = (0u32, 0u32, 0u32, 0u32, 0u32);
    let mut dx_total = 0i64;
    let mut dy_total = 0i64;
    while !fin.vencido() {
        let restante = fin.duracion_desde(Instante::ahora()).como_ms().max(1);
        let e = match suscripcion.esperar(plazo_ms(restante)) {
            Ok(e) => e,
            Err(Error::PlazoVencido) => break,
            Err(e) => return Err(Falla::con_error("usb: esperar un evento", e)),
        };
        match e.tipo {
            tipo_evento::TECLA => {
                teclas += 1;
                let estado = match e.estado {
                    estado_tecla::PRESIONADA => "presionada",
                    estado_tecla::SOLTADA => "soltada",
                    _ => "repetida",
                };
                println!(
                    "    {}tecla {} {} (página {:#04x}, código {:#06x}, modificadores {:#04x}){}",
                    color::VERDE_VIVO,
                    nombre_tecla(e.pagina, e.codigo),
                    estado,
                    e.pagina,
                    e.codigo,
                    e.modificadores,
                    color::REINICIAR
                );
            }
            tipo_evento::RATON => {
                if e.cambiados != 0 {
                    botones += 1;
                }
                if e.dx != 0 || e.dy != 0 || e.rueda != 0 || e.rueda_h != 0 {
                    movimientos += 1;
                }
                dx_total += i64::from(e.dx);
                dy_total += i64::from(e.dy);
                println!(
                    "    {}ratón dx {} dy {} rueda {}/{} botones {:#05b} (cambiaron {:#05b}){}",
                    color::VERDE_VIVO,
                    e.dx,
                    e.dy,
                    e.rueda,
                    e.rueda_h,
                    e.botones,
                    e.cambiados,
                    color::REINICIAR
                );
            }
            tipo_evento::CONEXION | tipo_evento::DESCONEXION => {
                conexiones += 1;
                println!(
                    "    {}{}: {}{}",
                    color::AMARILLO_VIVO,
                    if e.tipo == tipo_evento::CONEXION { "conectado" } else { "desconectado" },
                    linea(&e.aparato),
                    color::REINICIAR
                );
            }
            _ => resincronizados += 1,
        }
    }
    detalle.push(format!(
        "teclas {}, movimientos del ratón {} (suma dx {}, dy {}), cambios de botón {}, conexiones o desconexiones {}, resincronizaciones {}",
        teclas, movimientos, dx_total, dy_total, botones, conexiones, resincronizados
    ));
    Ok(dice(
        format!("se suscribió a las teclas, el ratón y las conexiones y escuchó {} s", ESPERA_ENTRADA_S),
        format!(
            "{} teclas, {} movimientos, {} cambios de botón, {} conexiones{}",
            teclas,
            movimientos,
            botones,
            conexiones,
            if teclas + movimientos + botones == 0 { " (nadie tocó el teclado ni el ratón en ese tiempo)" } else { "" }
        ),
    ))
}
