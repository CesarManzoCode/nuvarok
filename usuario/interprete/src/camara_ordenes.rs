//! Las órdenes `camara` y `tv`: el servicio de cámaras y televisión desde la
//! consola, con los permisos de cada programa.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use archivos::protocolo::abrir;
use biblioteca as nv;
use camara::cliente::{Cliente, Rechazo, Suceso};
use camara::permisos::{Clase, Decision, quien_pregunta};
use controlador::familias::camara::{
    Control, Fec, Formato, InfoControl, Intervalos, Lnb, Modulacion, Parametros, Pedido, SEGUNDO_100NS, Sistema, TipoControl,
};
use entorno::ancla::proteccion;
use entorno::sesion;
use nv::Error;
use nv::tiempo::{Duracion, monotonico, plazo_en};

use crate::shell::{Es, Hecho, Shell};

const SEGUNDO: i64 = 1_000_000_000;
/// Lo que se espera una foto.
const PLAZO_FOTO: Duracion = Duracion::desde_s(20);

fn mal(r: Rechazo) -> String {
    r.texto
}

fn numero<T: core::str::FromStr>(t: &str, que: &str) -> Result<T, String> {
    t.parse().map_err(|_| format!("«{}» no es {}", t, que))
}

/// El valor de `--nombre`, quitándolo de los argumentos.
fn opcion(args: &mut Vec<&str>, nombre: &str) -> Result<Option<String>, String> {
    let Some(i) = args.iter().position(|a| *a == nombre) else { return Ok(None) };
    if i + 1 >= args.len() {
        return Err(format!("a {} le falta su valor", nombre));
    }
    let v = String::from(args[i + 1]);
    args.drain(i..i + 2);
    Ok(Some(v))
}

/// Megahercios con decimales («474.166») en hercios.
fn hercios(t: &str) -> Result<u64, String> {
    let mal = || format!("«{}» no es una frecuencia en MHz", t);
    let (entera, decimal) = t.split_once(['.', ',']).unwrap_or((t, ""));
    let entera: u64 = entera.parse().map_err(|_| mal())?;
    if decimal.len() > 6 || !decimal.bytes().all(|b| b.is_ascii_digit()) {
        return Err(mal());
    }
    let mut fraccion = 0;
    for i in 0..6 {
        fraccion = fraccion * 10 + u64::from(decimal.as_bytes().get(i).map_or(0, |b| b - b'0'));
    }
    entera.checked_mul(1_000_000).and_then(|v| v.checked_add(fraccion)).ok_or_else(mal)
}

fn cuadros_por_segundo(intervalo: u32) -> String {
    if intervalo == 0 {
        return String::from("?");
    }
    let decimas = u64::from(SEGUNDO_100NS) * 10 / u64::from(intervalo);
    if decimas % 10 == 0 { format!("{}", decimas / 10) } else { format!("{}.{}", decimas / 10, decimas % 10) }
}

fn cadencias(i: &Intervalos) -> String {
    match i {
        Intervalos::Lista(l) => l.iter().map(|&v| cuadros_por_segundo(v)).collect::<Vec<_>>().join(" "),
        Intervalos::Continuo { minimo, maximo, .. } => format!("{}-{}", cuadros_por_segundo(*maximo), cuadros_por_segundo(*minimo)),
    }
}

/// El control que se nombra.
fn control(nombre: &str) -> Result<Control, String> {
    Control::TODOS
        .into_iter()
        .find(|c| c.nombre() == nombre)
        .ok_or_else(|| format!("no hay un control «{}» (ver «camara controles»)", nombre))
}

fn rango(c: &InfoControl) -> String {
    match c.tipo {
        TipoControl::Logico => String::from("si o no (1, 0)"),
        TipoControl::Menu => format!("uno de {}", c.opciones.iter().map(i64::to_string).collect::<Vec<_>>().join(" ")),
        TipoControl::Entero => format!("{} a {}, de {} en {}", c.minimo, c.maximo, c.paso.max(1), c.paso.max(1)),
    }
}

pub fn sistema_de(t: &str) -> Result<Sistema, String> {
    Ok(match t {
        "dvbt" => Sistema::DvbT,
        "dvbt2" => Sistema::DvbT2,
        "dvbc" => Sistema::DvbC,
        "qam" => Sistema::ClearQam,
        "dvbs" => Sistema::DvbS,
        "dvbs2" => Sistema::DvbS2,
        "atsc" => Sistema::Atsc,
        "isdbt" => Sistema::IsdbT,
        _ => return Err(format!("«{}» no es un sistema: dvbt, dvbt2, dvbc, qam, dvbs, dvbs2, atsc o isdbt", t)),
    })
}

fn modulacion_de(t: &str) -> Result<Modulacion, String> {
    Ok(match t {
        "auto" => Modulacion::Auto,
        "qpsk" => Modulacion::Qpsk,
        "8psk" => Modulacion::Psk8,
        "16apsk" => Modulacion::Apsk16,
        "32apsk" => Modulacion::Apsk32,
        "qam16" => Modulacion::Qam16,
        "qam32" => Modulacion::Qam32,
        "qam64" => Modulacion::Qam64,
        "qam128" => Modulacion::Qam128,
        "qam256" => Modulacion::Qam256,
        "8vsb" => Modulacion::Vsb8,
        _ => return Err(format!("«{}» no es una modulación", t)),
    })
}

fn fec_de(t: &str) -> Result<Fec, String> {
    Ok(match t {
        "auto" => Fec::Auto,
        "1/2" => Fec::F1_2,
        "2/3" => Fec::F2_3,
        "3/4" => Fec::F3_4,
        "3/5" => Fec::F3_5,
        "4/5" => Fec::F4_5,
        "5/6" => Fec::F5_6,
        "7/8" => Fec::F7_8,
        "8/9" => Fec::F8_9,
        "9/10" => Fec::F9_10,
        _ => return Err(format!("«{}» no es una tasa de código", t)),
    })
}

/// Lo que se le pide al sintonizador, de los argumentos de «tv sintonizar».
fn parametros(args: &mut Vec<&str>, frecuencia: &str) -> Result<Parametros, String> {
    let sistema = opcion(args, "--sistema")?.map_or(Ok(Sistema::DvbT), |t| sistema_de(&t))?;
    let satelite = matches!(sistema, Sistema::DvbS | Sistema::DvbS2);
    let mut p = camara::canales::parametros(sistema, hercios(frecuencia)?);
    if let Some(t) = opcion(args, "--ancho")? {
        p.ancho_hz = u32::try_from(hercios(&t)?).map_err(|_| format!("«{}» MHz no es un ancho de canal", t))?;
    }
    if let Some(t) = opcion(args, "--simbolos")? {
        p.simbolos = numero::<u32>(&t, "una velocidad en kBd")?.saturating_mul(1000);
    }
    if let Some(t) = opcion(args, "--modulacion")? {
        p.modulacion = modulacion_de(&t)?;
    }
    if let Some(t) = opcion(args, "--fec")? {
        p.fec = fec_de(&t)?;
    }
    p.flujo = opcion(args, "--flujo")?.map(|t| numero(&t, "un flujo de 0 a 255")).transpose()?;
    if satelite {
        let voltios = match opcion(args, "--polarizacion")?.as_deref() {
            None | Some("h" | "horizontal") => 18,
            Some("v" | "vertical") => 13,
            Some("apagado") => 0,
            Some(x) => return Err(format!("«{}» no es una polarización: h, v o apagado", x)),
        };
        let banda_alta = match args.iter().position(|a| *a == "--banda-alta") {
            Some(i) => {
                args.remove(i);
                true
            }
            None => false,
        };
        let puerto: Option<u8> = opcion(args, "--puerto")?.map(|t| numero(&t, "un puerto de 1 a 4")).transpose()?;
        let diseqc = match puerto {
            Some(n @ 1..=4) => {
                // DiSEqC 1.0, orden 0x38 al conmutador: puerto, polarización y banda.
                let dato = 0xf0 | (n - 1) << 2 | u8::from(voltios == 18) << 1 | u8::from(banda_alta);
                alloc::vec![alloc::vec![0xe0, 0x10, 0x38, dato]]
            }
            Some(n) => return Err(format!("el puerto DiSEqC va de 1 a 4, no {}", n)),
            None => Vec::new(),
        };
        p.lnb = Some(Lnb { voltios, tono: banda_alta, diseqc });
    }
    Ok(p)
}

impl Shell {
    fn camaras_cliente(&self) -> Result<Cliente, String> {
        let canal = self.sistema.canal(sesion::CAMARA).map_err(|f| format!("el servicio de cámaras no se alcanza: {}", f))?;
        Ok(Cliente::nuevo(canal))
    }

    /// La conexión del dueño, para ver y cambiar permisos: solo con super sudo.
    fn camaras_dueno(&self, orden: &str) -> Result<Cliente, String> {
        let canal = self.sistema.canal(sesion::CAMARA_ENTERO).map_err(|f| format!("{} (con «super-sudo {}»)", f, orden))?;
        Ok(Cliente::nuevo(canal))
    }

    /// Si la orden no se hizo porque el dueño aún no decidió, se le pregunta a
    /// quien está delante; la respuesta pide el super sudo y queda guardada.
    /// `true`: se permitió y hay que repetirla.
    fn camara_preguntar(&mut self, hecho: &Hecho, clase: Clase) -> Result<bool, String> {
        let Err(texto) = hecho else { return Ok(false) };
        let Some(programa) = quien_pregunta(texto).map(String::from) else { return Ok(false) };
        if self.consola.terminal.is_none() {
            return Ok(false);
        }
        let pregunta =
            format!("«{}» quiere usar {}. ¿Permitirlo y recordarlo? (s = sí, n = no, otra cosa = ahora no) ", programa, clase.nombre());
        let decision = match self.consola.preguntar(&pregunta)?.as_str() {
            "s" | "si" | "sí" => Decision::Permitir,
            "n" | "no" => Decision::Negar,
            _ => return Ok(false),
        };
        let levantadas = self.ancla.estado().map_err(|f| format!("super-sudo: {}", f))?.levantadas;
        let bajar = levantadas & proteccion::APARATOS == 0;
        if bajar {
            self.levantar_llave(proteccion::APARATOS, 0).map_err(|t| format!("super-sudo: {}", t))?;
        }
        let fijado = self
            .camaras_dueno(&format!("camara permitir {} {}", programa, clase.palabra()))
            .and_then(|c| c.fijar_permiso(&programa, clase, Some(decision)).map_err(mal));
        if bajar && let Err(f) = self.ancla.bajar() {
            self.aviso(&format!("super-sudo: NO se pudo bajar: {}", f));
        }
        fijado?;
        Ok(decision == Decision::Permitir)
    }

    pub fn orden_camara(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let hecho = self.camara_orden(args, es);
        if self.camara_preguntar(&hecho, Clase::Camara)? {
            return self.camara_orden(args, es);
        }
        hecho
    }

    pub fn orden_tv(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let hecho = self.tv_orden(args, es);
        if self.camara_preguntar(&hecho, Clase::Television)? {
            return self.tv_orden(args, es);
        }
        hecho
    }

    fn camara_orden(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let c = self.camaras_cliente()?;
        let mut a: Vec<&str> = args.iter().map(String::as_str).collect();
        match a.first().copied() {
            None | Some("lista") => self.camara_lista(&c, es),
            Some("informe") => {
                let t = c.informe().map_err(mal)?;
                self.di(es, &t);
                Ok(())
            }
            Some("controles") => {
                let n = self.camara_elegida(&c, a.get(1).copied())?;
                for x in c.controles(n).map_err(mal)? {
                    let valor = c.leer_control(n, x.control).map_or_else(|f| f.texto, |v| v.to_string());
                    let solo = if x.solo_lectura { " (solo lectura)" } else { "" };
                    self.linea(es, &format!("{:22} {:>8}   {}, de fábrica {}{}", x.control.nombre(), valor, rango(&x), x.defecto, solo));
                }
                Ok(())
            }
            Some("control") => {
                let [_, n, nombre, valor] = a[..] else {
                    return Err(String::from("uso: camara control <n> <nombre> <valor>"));
                };
                let n = numero(n, "un número de cámara")?;
                let valor = match valor {
                    "si" | "sí" => 1,
                    "no" => 0,
                    v => numero(v, "un valor")?,
                };
                c.fijar_control(n, control(nombre)?, valor).map_err(mal)
            }
            Some("foto") => {
                a.remove(0);
                let destino = match a.last() {
                    Some(x) if x.parse::<u32>().is_err() => a.pop().map(String::from),
                    _ => None,
                };
                let n = self.camara_elegida(&c, a.first().copied())?;
                let destino = self.ruta(destino.as_deref().unwrap_or("foto.bmp"));
                self.camara_foto(&c, n, &destino, es)
            }
            Some("permisos") => {
                let c = self.camaras_dueno("camara permisos")?;
                for (programa, clase, decision) in c.permisos().map_err(mal)? {
                    let quien = if programa.is_empty() { "(los demás)" } else { &programa };
                    self.linea(es, &format!("{:28} {:6} {}", quien, clase.palabra(), decision.palabra()));
                }
                Ok(())
            }
            Some("pedidos") => {
                let pedidos = self.camaras_dueno("camara pedidos")?.pedidos().map_err(mal)?;
                if pedidos.is_empty() {
                    self.linea(es, "nadie está esperando permiso");
                }
                for (programa, clase) in pedidos {
                    self.linea(es, &format!("«{}» quiere usar {}", programa, clase.nombre()));
                }
                Ok(())
            }
            Some(que @ ("permitir" | "negar" | "preguntar" | "olvidar")) => {
                let uso = || format!("uso: camara {} <programa>|--todos [tv]", que);
                let programa = match a.get(1).copied() {
                    Some("--todos") => "",
                    Some(p) => p,
                    None => return Err(uso()),
                };
                let clase = match a.get(2).copied() {
                    None => Clase::Camara,
                    Some(x) => Clase::de_palabra(x).ok_or_else(uso)?,
                };
                let dueno = self.camaras_dueno(&format!("camara {}", a.join(" ")))?;
                dueno.fijar_permiso(programa, clase, Decision::de_palabra(que)).map_err(mal)
            }
            Some(x) => Err(format!("no hay «camara {}» (ver «ayuda camara»)", x)),
        }
    }

    /// La que se dice, o la primera.
    fn camara_elegida(&self, c: &Cliente, dicha: Option<&str>) -> Result<u32, String> {
        match dicha {
            Some(t) => numero(t, "un número de cámara"),
            None => c.camaras().map_err(mal)?.first().map(|x| x.0).ok_or_else(|| String::from("no hay ninguna cámara")),
        }
    }

    fn camara_lista(&mut self, c: &Cliente, es: &mut Es) -> Hecho {
        let camaras = c.camaras().map_err(mal)?;
        if camaras.is_empty() {
            self.linea(es, "no hay ninguna cámara (ver «camara informe»)");
        }
        for (n, i) in camaras {
            self.linea(es, &format!("{}: {} ({:?}, {:?})", n, i.nombre, i.clase, i.posicion));
            for m in &i.modos {
                let fps = cadencias(&m.intervalos);
                self.linea(es, &format!("     {:>5}×{:<5} {:16} a {} cuadros/s", m.ancho, m.alto, m.formato.nombre(), fps));
            }
            for m in &i.fotos {
                self.linea(es, &format!("     {:>5}×{:<5} {:16} (foto fija)", m.ancho, m.alto, m.formato.nombre()));
            }
        }
        Ok(())
    }

    fn camara_foto(&mut self, c: &Cliente, n: u32, destino: &str, es: &mut Es) -> Hecho {
        // La más grande que dé: tal cual en JPEG si se pide un .jpg, y si no
        // convertida para guardarla como BMP.
        let jpeg = destino.ends_with(".jpg") || destino.ends_with(".jpeg");
        let formato = if jpeg { Formato::Mjpeg } else { Formato::Bgrx32 };
        let pedido = Pedido { formato, ancho: 0, alto: 0, intervalo: 0 };
        let sucesos = c.foto(n, &pedido).map_err(mal)?;
        let plazo = plazo_en(PLAZO_FOTO);
        loop {
            match sucesos.esperar(plazo).map_err(|r| format!("la foto no llegó: {}", r.texto))? {
                Suceso::Foto { abierto, datos, .. } => {
                    let mut pixeles = alloc::vec![0; datos.largo()];
                    datos.leer(&mut pixeles);
                    let archivo = if abierto.formato == Formato::Mjpeg {
                        camara::mjpeg::con_tablas(&pixeles)
                    } else {
                        camara::bmp::de_bgrx(abierto.ancho, abierto.alto, abierto.linea, &pixeles)
                            .ok_or_else(|| String::from("la foto llegó más corta que sus medidas"))?
                    };
                    self.fs().escribir_archivo(destino, &archivo, 0o644).map_err(|e| format!("escribir {}: {}", destino, e))?;
                    self.linea(es, &format!("{}: {}×{}", destino, abierto.ancho, abierto.alto));
                    return Ok(());
                }
                Suceso::Fallo { texto, .. } => return Err(texto),
                _ => {}
            }
        }
    }

    fn tv_orden(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let c = self.camaras_cliente()?;
        let mut a: Vec<&str> = args.iter().map(String::as_str).collect();
        let frontal = opcion(&mut a, "--frontal")?.map(|t| numero::<u32>(&t, "un número de sintonizador")).transpose()?;
        let frontal = || match frontal {
            Some(n) => Ok(n),
            None => c.frontales().map_err(mal)?.first().map(|x| x.0).ok_or_else(|| String::from("no hay ningún sintonizador")),
        };
        match a.first().copied() {
            None | Some("frontales") => {
                let todos = c.frontales().map_err(mal)?;
                if todos.is_empty() {
                    self.linea(es, "no hay ningún sintonizador (ver «camara informe»)");
                }
                for (n, i) in todos {
                    let sistemas: Vec<String> = i.sistemas.iter().map(|s| format!("{:?}", s)).collect();
                    self.linea(
                        es,
                        &format!(
                            "{}: {} — {}; {} a {} MHz",
                            n,
                            i.nombre,
                            sistemas.join(", "),
                            i.frecuencia_min_hz / 1_000_000,
                            i.frecuencia_max_hz / 1_000_000
                        ),
                    );
                }
                Ok(())
            }
            Some("sintonizar") => {
                a.remove(0);
                if a.is_empty() {
                    return Err(String::from("uso: tv sintonizar <MHz> [--sistema dvbt] [--ancho MHz] …"));
                }
                let frecuencia = a.remove(0);
                let p = parametros(&mut a, frecuencia)?;
                if let Some(x) = a.first() {
                    return Err(format!("sobra «{}» (ver «ayuda tv»)", x));
                }
                let n = frontal()?;
                c.sintonizar(n, &p).map_err(mal)?;
                self.tv_esperar_senal(&c, n, es)
            }
            Some("senal" | "señal") => {
                let n = frontal()?;
                let texto = self.tv_senal(&c, n)?.1;
                self.linea(es, &texto);
                Ok(())
            }
            Some("programas") => {
                let n = frontal()?;
                let limite = monotonico() + 12 * SEGUNDO;
                let programas = loop {
                    match c.programas(n) {
                        Ok(p) => break p,
                        Err(r) if r.error == Error::DebeEsperar && monotonico() < limite => nv::hilo::dormir_ns(300_000_000),
                        Err(r) => return Err(mal(r)),
                    }
                };
                for p in programas {
                    let flujos: Vec<String> = p.flujos.iter().map(|f| format!("{:#04x}:{}", f.tipo, f.pid)).collect();
                    let canal = p.virtual_.map(|(a, b)| format!(" {}.{}", a, b)).unwrap_or_default();
                    self.linea(es, &format!("{:5}{}  {}  [{}]", p.numero, canal, p.nombre, flujos.join(" ")));
                }
                Ok(())
            }
            Some("grabar") => {
                let (programa, destino, segundos) = match a[1..] {
                    [p, d] => (p, d, "60"),
                    [p, d, s] => (p, d, s),
                    _ => return Err(String::from("uso: tv grabar <programa|todo> <archivo.ts> [segundos]")),
                };
                let programa = if programa == "todo" { 0 } else { numero(programa, "un número de programa")? };
                let segundos: u32 = numero(segundos, "una cantidad de segundos")?;
                let destino = self.ruta(destino);
                let n = frontal()?;
                self.tv_grabar(&c, n, programa, &destino, segundos, es)
            }
            Some(x) => Err(format!("no hay «tv {}» (ver «ayuda tv»)", x)),
        }
    }

    fn tv_senal(&self, c: &Cliente, n: u32) -> Result<(bool, String), String> {
        let s = c.senal(n).map_err(mal)?;
        let paso = match (s.bloqueo, s.sincronia, s.portadora, s.senal) {
            (true, ..) => "enganchado",
            (_, true, ..) => "sincronizado, sin paquetes correctos",
            (_, _, true, _) => "portadora, sin sincronía",
            (_, _, _, true) => "señal, sin portadora",
            _ => "sin señal",
        };
        let mut t = String::from(paso);
        if let Some(v) = s.potencia_mdbm {
            t.push_str(&format!(", {} dBm", v / 1000));
        }
        if let Some(v) = s.ruido_mdb {
            t.push_str(&format!(", señal/ruido {} dB", v / 1000));
        }
        if let Some(v) = s.errores_bit {
            t.push_str(&format!(", {} bits mal de cada mil millones", v));
        }
        Ok((s.bloqueo, t))
    }

    fn tv_esperar_senal(&mut self, c: &Cliente, n: u32, es: &mut Es) -> Hecho {
        let limite = monotonico() + 6 * SEGUNDO;
        loop {
            let (bloqueo, texto) = self.tv_senal(c, n)?;
            if bloqueo || monotonico() >= limite {
                self.linea(es, &texto);
                return Ok(());
            }
            nv::hilo::dormir_ns(300_000_000);
        }
    }

    fn tv_grabar(&mut self, c: &Cliente, n: u32, programa: u16, destino: &str, segundos: u32, es: &mut Es) -> Hecho {
        let (flujo, sucesos) = c.abrir_ts(n, programa, &[]).map_err(mal)?;
        let fs = self.fs();
        let grabado = (|| -> Result<u64, String> {
            let archivo = fs
                .abrir(destino, abrir::ESCRIBIR | abrir::CREAR | abrir::TRUNCAR, 0o644)
                .map_err(|e| format!("{}: {}", destino, e))?;
            let limite = monotonico().saturating_add(i64::from(segundos) * SEGUNDO);
            let mut total = 0u64;
            while monotonico() < limite {
                match sucesos.esperar(plazo_en(Duracion::desde_s(5))) {
                    Ok(Suceso::Ts { datos, .. }) => {
                        let mut resto = &datos[..];
                        while !resto.is_empty() {
                            let escritos = archivo.escribir(resto).map_err(|e| format!("{}: {}", destino, e))?;
                            if escritos == 0 {
                                return Err(format!("{}: no se deja escribir más", destino));
                            }
                            total += escritos as u64;
                            resto = &resto[escritos.min(resto.len())..];
                        }
                    }
                    Ok(Suceso::Fallo { texto, .. }) => return Err(texto),
                    Ok(_) => {}
                    Err(r) if r.error == Error::PlazoVencido => return Err(String::from("no llegan paquetes: ¿hay señal?")),
                    Err(r) => return Err(mal(r)),
                }
            }
            Ok(total)
        })();
        let cerrado = c.cerrar(flujo).map_err(mal);
        let total = grabado?;
        self.linea(es, &format!("{}: {} KiB", destino, total / 1024));
        cerrado
    }
}
