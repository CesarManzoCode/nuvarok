//! Manejador de video (gráfica Radeon integrada, modo usuario): se lanza desde
//! el paquete de arranque con `manejadores` y se ejercita todo por su canal:
//! informe del aparato, conectores y EDID, modo actual, superficie propia,
//! cursor y plano, cambio a 1280×720 y vuelta, cambio de superficie en vsync
//! con su período medido, gama, aceleración y trabajos de un cliente con los
//! píxeles leídos de vuelta, audio de la salida, eventos y las comprobaciones
//! de cada parte. Toda espera tiene plazo y, pase lo que pase, al terminar se
//! suelta la pantalla para que la consola del núcleo vuelva a la vista.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Error;
use nv::entrada::{Inicio, ProgramaInicial};
use nv::interfaz::TipoRecurso;
use nv::tiempo::{Duracion, Instante, plazo_en};
use video::cliente::{Cliente, ErrorVideo, Superficie};
use video::edid::Edid;
use video::dibujo::{AnchoIndice, Cuadro, Llamada, Sombreado, Vertice, Zona};
use video::interfaz::{FormatoPixel, Modo, Superficie as SuperficieGpu};
use video::protocolo::{CuerpoCopia, EstadoRed, INICIO_CLIENTE, Rectangulo, evento, formato, motor, operacion, parte, permiso};

use super::administrador::Prueba as Administrador;
use super::manejadores::Manejadores;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

pub struct Prueba {
    /// El servicio sigue vivo hasta el final: el audio de la HDMI depende de él.
    cliente: Cliente,
}

fn falla(que: &str, e: ErrorVideo) -> Falla {
    Falla::con_error(format!("{}: {}", que, e.texto), e.error)
}

/// El conector en uso y el modo que se veía al empezar.
struct Pantalla {
    conector: u32,
    modo: Modo,
}

fn texto_modo(m: &Modo) -> String {
    let h = m.milihertz();
    format!("{}×{} a {}.{:03} Hz ({} kHz)", m.ancho, m.alto, h / 1000, h % 1000, m.reloj_khz)
}

/// Ocho barras de color con un marco blanco y una cruz que dice cuál es cuál.
fn patron(s: &Superficie, desfase: u32) {
    const BARRAS: [u32; 8] =
        [0xffff_ffff, 0xffff_ff00, 0xff00_ffff, 0xff00_ff00, 0xffff_00ff, 0xffff_0000, 0xff00_00ff, 0xff20_2020];
    let (ancho, alto) = (s.datos.ancho, s.datos.alto);
    let barra = (ancho / 8).max(1);
    for i in 0..8u32 {
        let color = BARRAS[((i + desfase) % 8) as usize];
        s.rellenar(Rectangulo { x: i * barra, y: 0, ancho: barra, alto }, color);
    }
    for r in [
        Rectangulo { x: 0, y: 0, ancho, alto: 4 },
        Rectangulo { x: 0, y: alto.saturating_sub(4), ancho, alto: 4 },
        Rectangulo { x: 0, y: 0, ancho: 4, alto },
        Rectangulo { x: ancho.saturating_sub(4), y: 0, ancho: 4, alto },
        Rectangulo { x: ancho / 2, y: 0, ancho: 1, alto },
        Rectangulo { x: 0, y: alto / 2, ancho, alto: 1 },
    ] {
        s.rellenar(r, 0xffff_ffff);
    }
}

fn superficie_con_patron(c: &Cliente, modo: &Modo, desfase: u32) -> Result<Superficie, Falla> {
    let s = c
        .crear_superficie(modo.ancho, modo.alto, formato::XRGB8888, false)
        .map_err(|e| falla("CREAR_SUPERFICIE", e))?;
    patron(&s, desfase);
    Ok(s)
}

/// Las comprobaciones comunes de `ESTADO` tras fijar un modo.
fn comprobar_estado(c: &Cliente, modo: &Modo, superficie: u32) -> Result<EstadoRed, Falla> {
    let e = c.estado().map_err(|e| falla("ESTADO", e))?;
    let visto = Modo::from(&e.modo);
    exigir(visto.ancho == modo.ancho && visto.alto == modo.alto, || {
        format!("se pidió {} y ESTADO dice {}", texto_modo(modo), texto_modo(&visto))
    })?;
    exigir(e.superficie == superficie && e.encendida == 1, || {
        format!("se mostró la superficie {} y ESTADO dice superficie {}, encendida {}", superficie, e.superficie, e.encendida)
    })?;
    Ok(e)
}

/// Espera la valla de una operación de la aceleración.
fn hecho(c: &Cliente, op: u32, nombre: &str, cuerpo: CuerpoCopia) -> Result<(), Falla> {
    let (m, valla) = c.operar(op, &cuerpo).map_err(|e| falla(nombre, e))?;
    c.esperar_valla(m, valla, Duracion::desde_s(3)).map_err(|e| falla(&format!("{}: ESPERAR_VALLA", nombre), e))
}

/// Cada canal de `visto` a no más de `tolerancia` del de `esperado`.
fn parecido(visto: u32, esperado: u32, tolerancia: u32) -> bool {
    (0..4).all(|c| {
        let (a, b) = (visto >> (c * 8) & 0xff, esperado >> (c * 8) & 0xff);
        a.abs_diff(b) <= tolerancia
    })
}

fn mirar(s: &Superficie, x: u32, y: u32, esperado: u32, tolerancia: u32, que: &str) -> Result<(), Falla> {
    let visto = s.pixel(x, y);
    exigir(parecido(visto, esperado, tolerancia), || {
        format!("{}: el píxel ({}, {}) es {:#010x} y debía ser {:#010x}", que, x, y, visto, esperado)
    })
}

fn rect(x: u32, y: u32, ancho: u32, alto: u32) -> Rectangulo {
    Rectangulo { x, y, ancho, alto }
}

fn lanzar(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    admin: &Administrador,
    manejadores: &mut Manejadores,
    salida: &mut Option<Cliente>,
) -> R {
    let entregado = manejadores.tomar(ctx, programas, Some(admin), video::NOMBRE_CANAL)?;
    let cliente = Cliente::nuevo(entregado.canal);
    let inicio = Instante::ahora();
    // El arranque del servicio (tabla, BIOS, pantalla, motor) ocurre antes de
    // que atienda: la primera respuesta lo espera.
    let estado = cliente.estado().map_err(|e| falla("ESTADO", e))?;
    *salida = Some(cliente);
    Ok(dice(
        &entregado.que,
        format!("{}; primera respuesta en {} (encendida {})", entregado.medido, inicio.transcurrido(), estado.encendida),
    ))
}

/// Lanza el servicio sin probarlo; vuelve cuando ya contesta.
pub fn encender(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    admin: &Administrador,
    manejadores: &mut Manejadores,
) -> Result<Prueba, Falla> {
    let mut cliente = None;
    lanzar(ctx, programas, admin, manejadores, &mut cliente)?;
    cliente.map(|cliente| Prueba { cliente }).ok_or_else(|| Falla::texto("no quedó lanzado"))
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    inicio: &Inicio,
    admin: Option<&Administrador>,
    manejadores: &mut Manejadores,
) -> Option<Prueba> {
    informe.seccion("video: gráfica Radeon integrada");
    let Some(admin) = admin else {
        informe.probar("Lanzar el servicio de video", || {
            Err(Falla::texto("el administrador de aparatos no está corriendo: el servicio de video le pide la gráfica a él"))
        });
        return None;
    };
    let mut cliente: Option<Cliente> = None;
    informe.probar("Lanzar el servicio de video y esperar su primera respuesta", || {
        lanzar(ctx, inicio.programas_con_indice(), admin, manejadores, &mut cliente)
    });
    let c = cliente?;

    probar_servicio(informe, &c);

    // Pase lo que pase, la consola del núcleo vuelve a quedar a la vista.
    let v = Prueba { cliente: c };
    v.soltar(informe, ctx);
    // Al final: apaga la imagen unos segundos y termina en la del núcleo.
    comprobaciones(informe, &v.cliente, parte::PANTALLA, "motor de pantalla (la imagen se apaga unos segundos)");
    Some(v)
}

impl Prueba {
    /// Otra conexión con el servicio, para dársela a `sistema`.
    pub fn conectar_canal(&self) -> Result<nv::Canal, Falla> {
        Ok(self.cliente.conectar().map_err(|e| falla("CONECTAR", e))?.en_canal())
    }

    /// La de `sistema`: es quien pone la energía que diga la configuración.
    pub fn conectar_canal_con_mando(&self) -> Result<nv::Canal, Falla> {
        Ok(self.cliente.conectar_con_mando().map_err(|e| falla("CONECTAR", e))?.en_canal())
    }

    /// Suelta la pantalla y comprueba que volvió lo que había.
    pub fn soltar(&self, informe: &mut Informe, ctx: &Ctx) {
        let c = &self.cliente;
        informe.probar("Soltar la pantalla: vuelve lo que dejó el firmware y la consola del núcleo", || {
            let suelta = c.soltar().map_err(|e| falla("SOLTAR", e));
            let estado = c.estado().map_err(|e| falla("ESTADO", e));
            if suelta.is_err() || estado.is_err() {
                // El servicio no contesta o no pudo: que el núcleo vuelva a
                // dibujar en la superficie del firmware.
                let recurso = ctx.raiz()?.derivar(TipoRecurso::Pantalla).en("RecursoDerivar(Pantalla)")?;
                recurso.cambiar_pantalla(None).en("PantallaCambiar(0)")?;
            }
            suelta?;
            let e = estado?;
            exigir(e.duena == 0, || format!("después de SOLTAR, ESTADO dice dueña {}", e.duena))?;
            Ok(dice("soltó la pantalla", format!("dueña 0, {}", texto_modo(&Modo::from(&e.modo)))))
        });
    }

    /// Toma la pantalla y la deja con señal HDMI y un patrón, con su audio
    /// encendido, para la sección de sonido. La pantalla queda tomada mientras
    /// viva lo que devuelve: después se llama a `soltar`.
    pub fn poner_con_sonido(&self, informe: &mut Informe) -> Option<Superficie> {
        let c = &self.cliente;
        let mut visible: Option<Superficie> = None;
        informe.probar("Poner la salida con sonido para la sección siguiente (queda un patrón a la vista)", || {
            if c.audio().map_err(|e| falla("AUDIO", e))?.is_none() {
                return Ok(dice("pidió la salida con audio", "la salida a la vista no declara audio"));
            }
            let antes = c.estado().map_err(|e| falla("ESTADO", e))?;
            let modo = Modo::from(&antes.modo);
            exigir(modo.ancho != 0, || String::from("ESTADO no dice qué modo hay puesto"))?;
            c.tomar().map_err(|e| falla("TOMAR", e))?;
            // Desde aquí hay que soltar la pantalla aunque algo falle.
            let puesto = (|| {
                let s = superficie_con_patron(c, &modo, 0)?;
                c.fijar_modo(antes.conector, &modo, Some(s.id())).map_err(|e| falla("FIJAR_MODO", e))?;
                Ok(s)
            })();
            let s = match puesto {
                Ok(s) => s,
                Err(f) => {
                    c.soltar().map_err(|e| falla("SOLTAR", e))?;
                    return Err(f);
                }
            };
            visible = Some(s);
            let audio = c.audio().map_err(|e| falla("AUDIO", e))?;
            exigir(audio.is_some_and(|a| a.datos.estado == 1), || {
                String::from("el audio de la salida no quedó encendido (ver el informe del servicio)")
            })?;
            Ok(dice("fijó el modo con su señal de sonido", format!("{}, conector {}", texto_modo(&modo), antes.conector)))
        });
        visible
    }
}

/// Pide al servicio las comprobaciones de una de sus partes.
fn comprobaciones(informe: &mut Informe, c: &Cliente, numero: u64, nombre: &str) {
    informe.probar_con(&format!("Comprobaciones propias: {}", nombre), |detalle| {
        let texto = c.probar(numero).map_err(|e| falla("PROBAR", e))?;
        let mut fallos = 0;
        let mut lineas = 0;
        for linea in texto.lines() {
            lineas += 1;
            if linea.contains(" · FALLO: ") {
                fallos += 1;
            }
            detalle.push(String::from(linea));
        }
        exigir(lineas > 0 && fallos == 0, || format!("{} comprobaciones fallaron de {}", fallos, lineas))?;
        Ok(dice("pidió al servicio sus comprobaciones", format!("{} bien", lineas)))
    });
}

fn probar_servicio(informe: &mut Informe, c: &Cliente) {
    informe.probar_con("Informe completo del aparato (cada etapa del arranque)", |detalle| {
        let texto = c.informe().map_err(|e| falla("INFORME", e))?;
        let mut fallos = 0;
        for linea in texto.lines() {
            if linea.starts_with("FALLO") {
                fallos += 1;
            }
            detalle.push(String::from(linea));
        }
        exigir(fallos == 0, || format!("el servicio anotó {} fallos (ver las líneas FALLO del informe)", fallos))?;
        Ok(dice("pidió el informe", format!("{} líneas, sin fallos", texto.lines().count())))
    });

    informe.probar("Suscrito a los eventos de energía", || {
        let i = c.energia().map_err(|e| falla("ENERGIA", e))?;
        exigir(i.suscrito == 1, || String::from("el servicio de video no oye los eventos de energía: no volvería a iniciar la gráfica tras dormir"))?;
        exigir(i.fallidos == 0, || format!("el servicio falló {} veces al reanudar", i.fallidos))?;
        Ok(dice("pidió su informe de energía", format!("suscrito; {} suspensiones, {} reanudaciones", i.suspensiones, i.reanudaciones)))
    });

    let mut pantalla: Option<Pantalla> = None;
    informe.probar_con("Conectores, EDID y modos", |detalle| {
        let conectores = c.conectores().map_err(|e| falla("CONECTORES", e))?;
        exigir(!conectores.is_empty(), || String::from("el BIOS de video no dio ningún conector"))?;
        let estado = c.estado().map_err(|e| falla("ESTADO", e))?;
        for k in &conectores {
            let d = &k.datos;
            detalle.push(format!(
                "conector {} «{}»: conectado {}, activo {}",
                d.id,
                k.nombre(),
                d.conectado,
                d.activo
            ));
            if d.conectado == 0 {
                continue;
            }
            let bytes = c.edid(d.id).map_err(|e| falla("EDID", e))?;
            let edid = Edid::leer(&bytes).map_err(|e| Falla::texto(format!("EDID del conector {}: {}", d.id, e)))?;
            let modos = c.modos(d.id).map_err(|e| falla("MODOS", e))?;
            detalle.push(format!(
                "  EDID de {} bytes: «{}», HDMI {}, TMDS hasta {} kHz, audio {}; {} modos{}",
                bytes.len(),
                edid.nombre(),
                edid.es_hdmi(),
                edid.reloj_tmds_maximo_khz(),
                edid.audio().is_some(),
                modos.len(),
                modos.first().map(|m| format!(", el preferido {}", texto_modo(m))).unwrap_or_default()
            ));
            exigir(!modos.is_empty(), || format!("el monitor del conector {} no da ningún modo", d.id))?;
            if pantalla.is_none() || d.activo != 0 {
                let actual = Modo::from(&estado.modo);
                let modo = if d.activo != 0 && actual.ancho != 0 { actual } else { modos[0] };
                pantalla = Some(Pantalla { conector: d.id, modo });
            }
        }
        let p = pantalla.as_ref().ok_or_else(|| Falla::texto("ningún conector tiene un monitor conectado"))?;
        Ok(dice(
            "leyó conectores, EDID y modos",
            format!("{} conectores; se prueba el {} en {}", conectores.len(), p.conector, texto_modo(&p.modo)),
        ))
    });

    informe.probar("Modo actual (el que dejó el firmware)", || {
        let e = c.estado().map_err(|e| falla("ESTADO", e))?;
        let m = Modo::from(&e.modo);
        exigir(m.ancho != 0 && e.encendida == 1, || format!("ESTADO: encendida {}, {}", e.encendida, texto_modo(&m)))?;
        Ok(dice("pidió el estado", format!("{}, conector {}, HDMI {}, superficie en {:#x}", texto_modo(&m), e.conector, e.hdmi, e.direccion)))
    });

    let Some(p) = pantalla else { return };

    let mut visible: Option<Superficie> = None;
    informe.probar("Tomar la pantalla y mostrar un patrón propio en el modo actual", || {
        c.tomar().map_err(|e| falla("TOMAR", e))?;
        let s = superficie_con_patron(c, &p.modo, 0)?;
        let inicio = Instante::ahora();
        c.fijar_modo(p.conector, &p.modo, Some(s.id())).map_err(|e| falla("FIJAR_MODO", e))?;
        let tardo = inicio.transcurrido();
        let e = comprobar_estado(c, &p.modo, s.id())?;
        mirar(&s, p.modo.ancho / 16, p.modo.alto / 4, 0xffff_ffff, 0, "patrón")?;
        nv::hilo::dormir(Duracion::desde_ms(500));
        let id = s.id();
        visible = Some(s);
        Ok(dice(
            "tomó la pantalla y fijó el modo actual con su superficie",
            format!("en {}; superficie {} en {:#x}", tardo, id, e.direccion),
        ))
    });
    if visible.is_none() {
        return;
    }

    informe.probar("Cursor por hardware: forma propia, se mueve y se apaga", || {
        let cursor = c.crear_superficie(64, 64, formato::ARGB8888, false).map_err(|e| falla("CREAR_SUPERFICIE", e))?;
        // Una flecha blanca con borde negro sobre fondo transparente.
        for y in 0..64u32 {
            for x in 0..64u32 {
                let dentro = x <= y && y < 40 && x + y < 56;
                let borde = dentro && (x == 0 || x == y || x + y == 55 || y == 39);
                cursor.poner(x, y, if borde { 0xff00_0000 } else if dentro { 0xffff_ffff } else { 0 });
            }
        }
        c.cursor(cursor.id(), 0, 0).map_err(|e| falla("CURSOR", e))?;
        for k in 0..30i32 {
            c.mover_cursor(100 + k * 20, 100 + k * 10).map_err(|e| falla("MOVER_CURSOR", e))?;
            c.esperar_vsync().map_err(|e| falla("ESPERAR_VSYNC", e))?;
        }
        c.mover_cursor(-20, -20).map_err(|e| falla("MOVER_CURSOR fuera de la pantalla", e))?;
        c.cursor(0, 0, 0).map_err(|e| falla("CURSOR apagado", e))?;
        c.destruir(cursor).map_err(|e| falla("DESTRUIR", e))?;
        Ok(dice("mostró un cursor de 64×64, lo movió 30 cuadros y lo apagó", "bien"))
    });

    informe.probar("Segundo plano: escalado, con transparencia, y se apaga", || {
        let s = c.crear_superficie(320, 180, formato::XRGB8888, false).map_err(|e| falla("CREAR_SUPERFICIE", e))?;
        patron(&s, 3);
        let (ancho, alto) = (p.modo.ancho, p.modo.alto);
        c.plano(s.id(), (ancho / 4) as i32, (alto / 4) as i32, ancho / 2, alto / 2, 192).map_err(|e| falla("PLANO", e))?;
        for _ in 0..30 {
            c.esperar_vsync().map_err(|e| falla("ESPERAR_VSYNC", e))?;
        }
        c.plano(0, 0, 0, 0, 0, 0).map_err(|e| falla("PLANO apagado", e))?;
        c.destruir(s).map_err(|e| falla("DESTRUIR", e))?;
        Ok(dice("puso un plano de 320×180 al doble tamaño del medio de la pantalla y lo quitó", "bien"))
    });

    informe.probar_con("Cambiar a 1280×720 un segundo y volver", |detalle| {
        let modos = c.modos(p.conector).map_err(|e| falla("MODOS", e))?;
        let otro = modos
            .iter()
            .filter(|m| m.ancho == 1280 && m.alto == 720 && !m.entrelazado)
            .min_by_key(|m| m.milihertz().abs_diff(60_000))
            .copied()
            .ok_or_else(|| Falla::con_error("el monitor no declara 1280×720", Error::NoSoportado))?;
        let s = superficie_con_patron(c, &otro, 1)?;
        let inicio = Instante::ahora();
        let cambio = c.fijar_modo(p.conector, &otro, Some(s.id())).map_err(|e| falla("FIJAR_MODO 1280×720", e));
        let tardo = inicio.transcurrido();
        let visto = cambio.and_then(|_| comprobar_estado(c, &otro, s.id()));
        nv::hilo::dormir(Duracion::desde_s(1));
        // La vuelta se hace aunque el cambio haya fallado.
        let actual = visible.as_ref().map(|s| s.id());
        let inicio = Instante::ahora();
        c.fijar_modo(p.conector, &p.modo, actual).map_err(|e| falla("FIJAR_MODO de vuelta", e))?;
        let vuelta = inicio.transcurrido();
        visto?;
        comprobar_estado(c, &p.modo, actual.unwrap_or(0))?;
        c.destruir(s).map_err(|e| falla("DESTRUIR", e))?;
        detalle.push(format!("{} en {}; vuelta a {} en {}", texto_modo(&otro), tardo, texto_modo(&p.modo), vuelta));
        Ok(dice("cambió de modo, mostró el patrón un segundo y volvió", "bien"))
    });

    informe.probar_con("Cambio de superficie en vsync y período medido", |detalle| {
        let otra = superficie_con_patron(c, &p.modo, 4)?;
        let primera = visible.as_ref().map(|s| s.id()).unwrap_or(0);
        let mut instantes = Vec::new();
        for k in 0..40u32 {
            let id = if k % 2 == 0 { otra.id() } else { primera };
            instantes.push(c.mostrar(id, true).map_err(|e| falla("MOSTRAR", e))?);
        }
        c.mostrar(primera, true).map_err(|e| falla("MOSTRAR", e))?;
        let mut periodos: Vec<i64> = instantes.windows(2).map(|v| v[1] - v[0]).collect();
        periodos.sort_unstable();
        let mediana = periodos.get(periodos.len() / 2).copied().unwrap_or(0);
        let esperado = 1_000_000_000_000i64 / i64::from(p.modo.milihertz().max(1));
        detalle.push(format!(
            "período mediano {} µs (mínimo {}, máximo {}); el del modo es {} µs",
            mediana / 1000,
            periodos.first().copied().unwrap_or(0) / 1000,
            periodos.last().copied().unwrap_or(0) / 1000,
            esperado / 1000
        ));
        exigir(mediana >= esperado * 9 / 10 && mediana <= esperado * 11 / 10, || {
            format!("el cambio en vsync tarda {} µs por cuadro y el modo {} µs", mediana / 1000, esperado / 1000)
        })?;
        c.destruir(otra).map_err(|e| falla("DESTRUIR", e))?;
        Ok(dice("alternó dos superficies 40 veces, cada una en su vsync", format!("{} µs por cuadro", mediana / 1000)))
    });

    informe.probar("Gama: tabla invertida un momento y la identidad otra vez", || {
        let mut tabla = [[0u16; 3]; video::protocolo::ENTRADAS_GAMA];
        for (i, e) in tabla.iter_mut().enumerate() {
            let v = ((255 - i) * 257) as u16;
            *e = [v, v, v];
        }
        c.gama(Some(&tabla)).map_err(|e| falla("GAMA", e))?;
        nv::hilo::dormir(Duracion::desde_ms(300));
        c.gama(None).map_err(|e| falla("GAMA identidad", e))?;
        Ok(dice("cargó una tabla invertida 0,3 s y la quitó", "bien"))
    });

    informe.probar_con("Aceleración: llenar, copiar, mezclar, escalar y convertir, con los píxeles leídos", |detalle| {
        let inicio = Instante::ahora();
        let destino = c.crear_superficie(256, 256, formato::XRGB8888, false).map_err(|e| falla("CREAR_SUPERFICIE", e))?;
        let origen = c.crear_superficie(256, 256, formato::XRGB8888, false).map_err(|e| falla("CREAR_SUPERFICIE", e))?;
        for y in 0..256u32 {
            for x in 0..256u32 {
                origen.poner(x, y, 0xff00_0000 | x << 16 | y << 8 | 0x55);
            }
        }
        let cuerpo = |o: u32, d: u32, ro: Rectangulo, rd: Rectangulo, color: u32, alfa: u32| CuerpoCopia {
            origen: o,
            destino: d,
            rect_origen: ro,
            rect_destino: rd,
            color,
            alfa,
        };
        let todo = rect(0, 0, 256, 256);
        let azul = 0xff00_00ff;
        hecho(c, operacion::LLENAR, "LLENAR", cuerpo(0, destino.id(), Rectangulo::default(), todo, azul, 0))?;
        for (x, y) in [(0, 0), (255, 0), (128, 128), (255, 255)] {
            mirar(&destino, x, y, azul, 0, "LLENAR")?;
        }
        detalle.push(String::from("llenar: bien"));

        let zona = rect(16, 32, 128, 96);
        hecho(c, operacion::COPIAR, "COPIAR", cuerpo(origen.id(), destino.id(), zona, rect(64, 80, 128, 96), 0, 0))?;
        for (dx, dy) in [(0, 0), (127, 0), (50, 40), (127, 95)] {
            mirar(&destino, 64 + dx, 80 + dy, origen.pixel(16 + dx, 32 + dy), 0, "COPIAR")?;
        }
        mirar(&destino, 63, 80, azul, 0, "COPIAR, fuera de la zona")?;
        detalle.push(String::from("copiar: bien"));

        let encima = c.crear_superficie(64, 64, formato::ARGB8888, false).map_err(|e| falla("CREAR_SUPERFICIE", e))?;
        // Rojo al 50 %, premultiplicado.
        encima.rellenar(rect(0, 0, 64, 64), 0x8080_0000);
        let chico = rect(0, 0, 64, 64);
        hecho(c, operacion::MEZCLAR, "MEZCLAR", cuerpo(encima.id(), destino.id(), chico, chico, 0, 255))?;
        mirar(&destino, 10, 10, 0xff80_007f, 2, "MEZCLAR")?;
        detalle.push(String::from("mezclar: bien"));

        // Cuadros de 32×32 que al escalar al doble quedan de 64×64.
        for y in 0..64u32 {
            for x in 0..64u32 {
                origen.poner(x, y, if (x / 32 + y / 32) % 2 == 0 { 0xff00_ff00 } else { 0xffff_0000 });
            }
        }
        hecho(c, operacion::ESCALAR, "ESCALAR", cuerpo(origen.id(), destino.id(), chico, rect(128, 128, 128, 128), 0, 0))?;
        mirar(&destino, 128 + 32, 128 + 32, 0xff00_ff00, 0, "ESCALAR")?;
        mirar(&destino, 128 + 96, 128 + 32, 0xffff_0000, 0, "ESCALAR")?;
        mirar(&destino, 128 + 96, 128 + 96, 0xff00_ff00, 0, "ESCALAR")?;
        detalle.push(String::from("escalar: bien"));

        let ancha = c.crear_superficie(64, 64, formato::XRGB2101010, false).map_err(|e| falla("CREAR_SUPERFICIE", e))?;
        hecho(c, operacion::CONVERTIR, "CONVERTIR", cuerpo(origen.id(), ancha.id(), chico, chico, 0, 0))?;
        let visto = ancha.pixel(8, 8);
        let (r, g, b) = (visto >> 20 & 0x3ff, visto >> 10 & 0x3ff, visto & 0x3ff);
        exigir(r <= 3 && g >= 1020 && b <= 3, || format!("CONVERTIR: el verde puro quedó en R {} G {} B {} de 1023", r, g, b))?;
        detalle.push(String::from("convertir a 10 bits: bien"));

        for s in [destino, origen, encima, ancha] {
            c.destruir(s).map_err(|e| falla("DESTRUIR", e))?;
        }
        Ok(dice("hizo las cinco operaciones con la gráfica y leyó el resultado", format!("en {}", inicio.transcurrido())))
    });

    informe.probar("Trabajo de un cliente en su propio espacio de la gráfica", || {
        const DONDE: u64 = INICIO_CLIENTE;
        const DATO: usize = 2048;
        const MARCA: u32 = 0xcafe_1234;
        let b = c.crear_bufer(4096, true).map_err(|e| falla("CREAR_BUFER", e))?;
        c.abrir_espacio().map_err(|e| falla("ABRIR_ESPACIO", e))?;
        c.mapear(b.id(), DONDE, permiso::ESCRIBIR).map_err(|e| falla("MAPEAR", e))?;
        let destino = DONDE + DATO as u64;
        // PM4: WRITE_DATA a memoria con confirmación.
        let ordenes = [3 << 30 | 3 << 16 | 0x37 << 8, 5 << 8 | 1 << 20, destino as u32, (destino >> 32) as u32, MARCA];
        let inicio = Instante::ahora();
        let trabajo = c.enviar(motor::GRAFICOS, &ordenes).map_err(|e| falla("ENVIAR", e))?;
        c.esperar_trabajo(trabajo).map_err(|e| falla("ESPERAR_TRABAJO", e))?;
        let tardo = inicio.transcurrido();
        let visto = b.palabra(DATO);
        exigir(visto == MARCA, || format!("la gráfica debía escribir {:#010x} y hay {:#010x}", MARCA, visto))?;
        let terminado = c.terminado(trabajo).map_err(|e| falla("ESTADO_TRABAJO", e))?;
        exigir(terminado, || String::from("el trabajo esperado no figura como terminado"))?;
        c.desmapear(DONDE).map_err(|e| falla("DESMAPEAR", e))?;
        c.destruir(b).map_err(|e| falla("DESTRUIR", e))?;
        c.cerrar_espacio().map_err(|e| falla("CERRAR_ESPACIO", e))?;
        Ok(dice("mapeó un búfer suyo, mandó órdenes al motor de gráficos y esperó el trabajo", format!("escrito en {}", tardo)))
    });

    informe.probar("Dibujo de un cliente: un triángulo en su superficie", || {
        const VERTICES: u64 = INICIO_CLIENTE;
        const PANTALLA: u64 = INICIO_CLIENTE + 0x10_0000;
        let datos = c.crear_bufer(4096, true).map_err(|e| falla("CREAR_BUFER", e))?;
        let destino = c.crear_superficie(64, 64, formato::XRGB8888, true).map_err(|e| falla("CREAR_SUPERFICIE", e))?;
        // Un triángulo rojo que cubre toda la superficie; tras los vértices,
        // sus índices.
        let rojo = |x: f32, y: f32| Vertice { posicion: [x, y, 0.0, 1.0], color: [1.0, 0.0, 0.0, 1.0], textura: [0.0; 2] };
        for (i, v) in [rojo(-1.0, -1.0), rojo(3.0, -1.0), rojo(-1.0, 3.0)].iter().enumerate() {
            let bytes: Vec<u8> = v.palabras().iter().flat_map(|p| p.to_le_bytes()).collect();
            datos.escribir(i * bytes.len(), &bytes);
        }
        datos.escribir(1024, &[0, 0, 1, 0, 2, 0]);
        c.mapear(datos.id(), VERTICES, 0).map_err(|e| falla("MAPEAR vértices", e))?;
        c.mapear(destino.id(), PANTALLA, permiso::ESCRIBIR).map_err(|e| falla("MAPEAR destino", e))?;
        let llamada = Llamada::nueva(
            Zona { direccion: VERTICES, largo: 3 * 40 },
            Zona { direccion: VERTICES + 1024, largo: 6 },
            AnchoIndice::Bits16,
            3,
            Sombreado::Color,
        );
        let cuadro = Cuadro {
            destino: SuperficieGpu {
                direccion: PANTALLA,
                ancho: 64,
                alto: 64,
                paso: destino.datos.paso,
                formato: FormatoPixel::Xrgb8888,
            },
            profundidad: None,
            limpiar: Some([0.0, 0.0, 1.0, 1.0]),
            limpiar_z: None,
            dibujos: alloc::vec![llamada],
        };
        // Dibuja y dice qué quedó: vacío si toda la superficie salió roja.
        let intentar = |cuadro: &Cuadro| -> Result<String, Falla> {
            let trabajo = c.dibujar(cuadro).map_err(|e| falla("DIBUJAR", e))?;
            c.esperar_trabajo(trabajo).map_err(|e| falla("ESPERAR_TRABAJO", e))?;
            let (mut fondo, mut otros, mut primero) = (0, 0, None);
            for (x, y) in (0..64).flat_map(|y| (0..64).map(move |x| (x, y))) {
                let visto = destino.pixel(x, y) & 0x00ff_ffff;
                if parecido(visto, 0x00ff_0000, 2) {
                    continue;
                }
                primero = primero.or(Some((x, y, visto)));
                if parecido(visto, 0x0000_00ff, 2) { fondo += 1 } else { otros += 1 }
            }
            Ok(primero.map_or_else(String::new, |(x, y, visto)| {
                format!("de 4096 píxeles, {} del fondo y {} de otro color; el primero, ({}, {}) = {:#08x}", fondo, otros, x, y, visto)
            }))
        };
        let primera = intentar(&cuadro)?;
        if !primera.is_empty() {
            // Sigue siendo un fallo; lo que sigue dice de qué lado está (E-217).
            let bien = |s: String| if s.is_empty() { String::from("todo rojo") } else { s };
            let leidos: Vec<u32> = (0..30).map(|i| datos.palabra(i * 4)).collect();
            let indices = [datos.palabra(1024), datos.palabra(1028)];
            let segunda = bien(intentar(&cuadro)?);
            const OTRO_LUGAR: u64 = INICIO_CLIENTE + 0x20_0000;
            c.mapear(datos.id(), OTRO_LUGAR, 0).map_err(|e| falla("MAPEAR vértices en otro lugar", e))?;
            let mut movido = cuadro.clone();
            for d in &mut movido.dibujos {
                d.vertices.direccion = OTRO_LUGAR;
                d.indices.direccion = OTRO_LUGAR + 1024;
            }
            let tercera = bien(intentar(&movido)?);
            let servicio = c.informe().map_err(|e| falla("INFORME", e))?;
            let memoria: Vec<&str> = servicio.lines().filter(|l| l.contains("fallo de memoria") || l.contains("GFXHUB:")).collect();
            return Err(Falla::texto(format!(
                "el triángulo rojo no cubrió la superficie: {}. El mismo cuadro otra vez: {}. Con los vértices en otra dirección: {}. Vértices en memoria {:x?}, índices {:x?}. {}",
                primera,
                segunda,
                tercera,
                leidos,
                indices,
                memoria.join("; ")
            )));
        }
        c.desmapear(VERTICES).map_err(|e| falla("DESMAPEAR", e))?;
        c.desmapear(PANTALLA).map_err(|e| falla("DESMAPEAR", e))?;
        c.destruir(datos).map_err(|e| falla("DESTRUIR", e))?;
        c.destruir(destino).map_err(|e| falla("DESTRUIR", e))?;
        Ok(dice("dibujó un triángulo desde su espacio y leyó sus píxeles", "rojo en los 4096 píxeles"))
    });

    informe.probar_con("Audio de la salida (ELD del monitor)", |detalle| {
        let Some(a) = c.audio().map_err(|e| falla("AUDIO", e))? else {
            let edid = c.edid(p.conector).map_err(|e| falla("EDID", e))?;
            let con_audio = Edid::leer(&edid).ok().and_then(|e| e.audio()).is_some();
            exigir(!con_audio, || String::from("el monitor declara audio y el servicio no da ninguna salida con audio"))?;
            return Err(Falla::con_error("el monitor no declara audio", Error::NoSoportado));
        };
        let m = &a.monitor;
        detalle.push(format!(
            "conector {}: «{}», altavoces {:#04x}, {} descriptores, ELD de {} bytes",
            a.datos.conector,
            m.nombre,
            m.altavoces,
            m.descriptores.len(),
            a.eld.len()
        ));
        exigir(a.datos.estado == 1, || String::from("el audio de la salida no quedó encendido (ver el informe del servicio)"))?;
        Ok(dice("pidió la salida con audio", format!("encendida, {} descriptores", m.descriptores.len())))
    });

    informe.probar("Eventos de vsync por suscripción", || {
        let s = c.suscribir(evento::VSYNC).map_err(|e| falla("SUSCRIBIR", e))?;
        let mut instantes = Vec::new();
        while instantes.len() < 3 {
            let e = s.esperar(plazo_en(Duracion::desde_s(2))).en("esperar un evento")?;
            if e.tipo == evento::VSYNC {
                instantes.push(e.b as i64);
            }
        }
        drop(s);
        Ok(dice("se suscribió y recibió 3 vsync", format!("separados {} y {} µs", (instantes[1] - instantes[0]) / 1000, (instantes[2] - instantes[1]) / 1000)))
    });

    for (numero, nombre) in [
        (parte::ATOM, "BIOS de video (ATOM)"),
        (parte::EDID, "datos del monitor (EDID, tiempos, paquetes)"),
        (parte::GPU, "motor de la gráfica"),
        (parte::ACELERACION, "aceleración 2D contra el procesador"),
        (parte::DIBUJO, "dibujo y trabajos de clientes"),
    ] {
        comprobaciones(informe, c, numero, nombre);
    }

    if let Some(s) = visible {
        drop(s);
    }
}
