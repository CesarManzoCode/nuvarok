//! La orden `wifi`: todo lo que se puede hacer con el servicio `wifi` desde la
//! consola.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::llamar::Fallo;
use entorno::sesion;
use nv::tiempo::{Duracion, monotonico, plazo_en};
use wifi::Cliente;
use wifi::mando;
use wifi::protocolo::{AjustesRed, Clase, Empresa, Estado, Fase, Guardada, Perfil, PuntoAcceso, RedVista, Tarjeta, aviso};

use crate::shell::{Es, Hecho, Shell};

const MEDIO_SEGUNDO: u64 = 500_000_000;
const PLAZO_BUSQUEDA: i64 = 15_000_000_000;
const PLAZO_CONEXION: i64 = 45_000_000_000;

/// Las opciones sin valor.
const MARCAS: [&str; 7] = ["--oculta", "--abierta", "--wep", "--mostrar", "--no-guardar", "--aislar", "--preguntar"];
/// Las que llevan uno detrás.
const CON_VALOR: [&str; 16] = [
    "--tarjeta",
    "--usuario",
    "--anonima",
    "--metodo",
    "--interno",
    "--certificado",
    "--raices",
    "--servidor",
    "--huella",
    "--banda",
    "--bssid",
    "--identificador",
    "--seguridad",
    "--canal",
    "--ancho",
    "--prioridad",
];

struct Argumentos {
    sueltos: Vec<String>,
    marcas: Vec<String>,
    valores: Vec<(String, String)>,
}

impl Argumentos {
    fn de(args: &[String]) -> Result<Argumentos, String> {
        let mut r = Argumentos { sueltos: Vec::new(), marcas: Vec::new(), valores: Vec::new() };
        let mut i = args.iter();
        while let Some(a) = i.next() {
            if MARCAS.contains(&a.as_str()) {
                r.marcas.push(a.clone());
            } else if CON_VALOR.contains(&a.as_str()) {
                let v = i.next().ok_or_else(|| format!("a {} le falta su valor", a))?;
                r.valores.push((a.clone(), v.clone()));
            } else if a.starts_with("--") {
                return Err(format!("no hay una opción «{}» (ver «ayuda wifi»)", a));
            } else {
                r.sueltos.push(a.clone());
            }
        }
        Ok(r)
    }

    fn marca(&self, m: &str) -> bool {
        self.marcas.iter().any(|x| x == m)
    }

    fn valor(&self, n: &str) -> Option<&str> {
        self.valores.iter().find(|x| x.0 == n).map(|x| x.1.as_str())
    }

    fn numero(&self, n: &str) -> Result<Option<u32>, String> {
        self.valor(n).map(|v| v.parse().map_err(|_| format!("{}: «{}» no es un número", n, v))).transpose()
    }
}

fn mal(f: Fallo) -> String {
    f.texto
}

fn si_no(t: &str) -> Result<bool, String> {
    match t {
        "si" | "sí" => Ok(true),
        "no" => Ok(false),
        _ => Err(format!("«{}» no es si ni no", t)),
    }
}

fn leer_mac(t: &str) -> Option<[u8; 6]> {
    let mut mac = [0u8; 6];
    let mut partes = t.split(':');
    for b in &mut mac {
        *b = u8::from_str_radix(partes.next()?, 16).ok()?;
    }
    partes.next().is_none().then_some(mac)
}

fn posicion(lista: &[&str], nombre: &str, que: &str) -> Result<u32, String> {
    lista.iter().position(|x| *x == nombre).map(|k| k as u32).ok_or_else(|| format!("{}: es uno de: {}", que, lista.join(", ")))
}

impl Shell {
    fn wifi_cliente(&self) -> Result<Cliente, String> {
        let canal = self.sistema.canal(sesion::WIFI).map_err(|f| format!("el servicio de Wi-Fi no se alcanza: {}", f))?;
        Ok(Cliente::nuevo(canal))
    }

    fn wifi_tarjeta(&self, w: &Cliente, a: &Argumentos) -> Result<Tarjeta, String> {
        let todas = w.tarjetas().map_err(mal)?;
        let t = match a.valor("--tarjeta") {
            Some(n) => todas.iter().find(|t| t.nombre == n).ok_or_else(|| format!("no hay una tarjeta «{}» (ver «wifi tarjetas»)", n))?,
            None => mando::elegir(&todas).ok_or_else(|| String::from(mando::SIN_TARJETA))?,
        };
        Ok(t.clone())
    }

    pub fn orden_wifi(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let a = Argumentos::de(args)?;
        let sueltos: Vec<&str> = a.sueltos.iter().map(String::as_str).collect();
        let w = self.wifi_cliente()?;
        match sueltos[..] {
            [] | ["estado"] => self.wifi_estado(&w, &a, es),
            ["tarjetas"] => self.wifi_tarjetas(&w, es),
            ["detalles"] => {
                let t = self.wifi_tarjeta(&w, &a)?;
                self.wifi_estado(&w, &a, es)?;
                let texto = w.detalle(t.id).map_err(mal)?;
                self.linea(es, &texto);
                Ok(())
            }
            ["encender"] | ["apagar"] => {
                let si = sueltos[0] == "encender";
                let t = self.wifi_tarjeta(&w, &a)?;
                w.encender(t.id, si).map_err(|f| mando::explicar(&f.texto))?;
                self.linea(es, if si { "Wi-Fi encendido" } else { "Wi-Fi apagado" });
                Ok(())
            }
            ["buscar"] => {
                let t = self.wifi_tarjeta(&w, &a)?;
                self.wifi_buscar(&w, t.id)?;
                self.wifi_redes(&w, t.id, es)
            }
            ["redes"] => {
                let t = self.wifi_tarjeta(&w, &a)?;
                self.wifi_redes(&w, t.id, es)
            }
            ["conectar", nombre] => self.wifi_conectar(&w, &a, nombre, es),
            ["desconectar"] => {
                let t = self.wifi_tarjeta(&w, &a)?;
                w.desconectar(t.id).map_err(mal)?;
                self.linea(es, "desconectada");
                Ok(())
            }
            ["guardadas"] => self.wifi_guardadas(&w, es),
            ["olvidar", nombre] => {
                for g in self.wifi_guardada(&w, nombre)? {
                    w.olvidar(g.id).map_err(mal)?;
                }
                self.linea(es, &format!("«{}» olvidada", nombre));
                Ok(())
            }
            ["prioridad", nombre, n] => {
                let n: i32 = n.parse().map_err(|_| format!("«{}» no es un número", n))?;
                for g in self.wifi_guardada(&w, nombre)? {
                    w.prioridad(g.id, n, g.perfil.automatica).map_err(mal)?;
                }
                Ok(())
            }
            ["auto", nombre, v] => {
                let v = si_no(v)?;
                for g in self.wifi_guardada(&w, nombre)? {
                    w.prioridad(g.id, g.perfil.prioridad, v).map_err(mal)?;
                }
                Ok(())
            }
            ["mac", nombre, v] => {
                let propia = match v {
                    "aleatoria" => true,
                    "fabrica" | "fábrica" => false,
                    _ => return Err(String::from("uso: wifi mac <red> aleatoria|fabrica")),
                };
                for g in self.wifi_guardada(&w, nombre)? {
                    // Sin secretos: el servicio conserva los que tenía.
                    let p = Perfil { mac_propia: propia, ..g.perfil };
                    w.guardar(&p).map_err(mal)?;
                }
                Ok(())
            }
            ["medida", nombre, v] => {
                let v = si_no(v)?;
                self.wifi_ajustar(&w, nombre, |x| x.medida = v)
            }
            ["ip", nombre, "auto"] => self.wifi_ajustar(&w, nombre, |x| {
                x.fija = false;
                x.direccion = [0; 4];
                x.prefijo = 0;
                x.puerta = [0; 4];
            }),
            ["ip", nombre, direccion] | ["ip", nombre, direccion, _] => {
                let (ip, bits) = mando::leer_con_prefijo(direccion).ok_or_else(|| format!("«{}» no es auto ni una dirección como 192.168.1.5/24", direccion))?;
                let puerta = match sueltos.get(3) {
                    Some(p) => mando::leer_ip(p).ok_or_else(|| format!("«{}» no es una dirección", p))?,
                    None => [0; 4],
                };
                self.wifi_ajustar(&w, nombre, |x| {
                    x.fija = true;
                    x.direccion = ip;
                    x.prefijo = bits;
                    x.puerta = puerta;
                })
            }
            ["dns", nombre, ref resto @ ..] if !resto.is_empty() => {
                let dns = if resto == ["auto"] {
                    Vec::new()
                } else {
                    mando::leer_ips(&resto.join(" ")).ok_or_else(|| String::from("los servidores DNS son auto o direcciones como 1.1.1.1"))?
                };
                self.wifi_ajustar(&w, nombre, |x| x.dns = dns.clone())
            }
            ["punto", ref resto @ ..] => self.wifi_punto(&w, &a, resto, es),
            ["pais"] | ["país"] => {
                let t = self.wifi_tarjeta(&w, &a)?;
                self.linea(es, if t.pais.is_empty() { "sin país: se deduce de las redes que se oyen" } else { &t.pais });
                Ok(())
            }
            ["pais", p] | ["país", p] => w.pais(if p == "auto" { "" } else { p }).map_err(mal),
            ["ahorro", n] => {
                let n = posicion(&mando::AHORROS, n, "wifi ahorro")?;
                w.ahorro(n).map_err(mal)
            }
            ["despertar"] => {
                let (_, nivel) = w.preferencias().map_err(mal)?;
                self.linea(es, if nivel == 0 { "no: con el equipo dormido no se hace caso de la red" } else { "si: un paquete mágico despierta al equipo, si la tarjeta sabe" });
                Ok(())
            }
            ["despertar", v] => w.despertar(u32::from(si_no(v)?)).map_err(mal),
            _ => Err(String::from("no se entiende (ver «ayuda wifi»)")),
        }
    }

    fn wifi_estado(&mut self, w: &Cliente, a: &Argumentos, es: &mut Es) -> Hecho {
        let t = self.wifi_tarjeta(w, a)?;
        self.linea(es, &format!("Tarjeta: {} ({})", t.nombre, t.chip));
        if !t.lista {
            self.linea(es, &mando::explicar(&t.fallo));
            return Ok(());
        }
        let e = w.estado(t.id).map_err(mal)?;
        for renglon in mando::detalles(&e) {
            self.linea(es, &renglon);
        }
        Ok(())
    }

    fn wifi_tarjetas(&mut self, w: &Cliente, es: &mut Es) -> Hecho {
        let todas = w.tarjetas().map_err(mal)?;
        if todas.is_empty() {
            self.linea(es, mando::SIN_TARJETA);
        }
        for t in todas {
            self.linea(es, &format!("{}: {} (controlador {})", t.nombre, t.chip, t.controlador));
            if !t.lista {
                self.linea(es, &format!("  {}", mando::explicar(&t.fallo)));
                continue;
            }
            let radio = if t.interruptor { "apagada por su interruptor" } else if t.encendida { "encendida" } else { "apagada" };
            let punto = if t.punto_acceso { ", puede ser punto de acceso" } else { "" };
            self.linea(es, &format!("  MAC {}, {}, radio {}{}", mando::texto_mac(&t.mac), mando::bandas(t.bandas), radio, punto));
        }
        Ok(())
    }

    /// Busca y espera a que termine.
    fn wifi_buscar(&mut self, w: &Cliente, tarjeta: u32) -> Hecho {
        let avisos = w.suscribir().map_err(mal)?;
        w.buscar(tarjeta).map_err(|f| mando::explicar(&f.texto))?;
        let limite = monotonico() + PLAZO_BUSQUEDA;
        while monotonico() < limite {
            self.consola.seguir()?;
            match avisos.esperar(plazo_en(Duracion::desde_ns(MEDIO_SEGUNDO))) {
                Ok(x) if x.tipo == aviso::REDES && x.tarjeta == tarjeta => break,
                Err(nv::Error::ParCerrado) => return Err(String::from("el servicio de Wi-Fi se cerró")),
                _ => {}
            }
        }
        Ok(())
    }

    fn wifi_redes(&mut self, w: &Cliente, tarjeta: u32, es: &mut Es) -> Hecho {
        let redes = w.redes(tarjeta).map_err(mal)?;
        if redes.is_empty() {
            self.linea(es, "no se ve ninguna red (ver «wifi buscar»)");
            return Ok(());
        }
        self.linea(es, "  señal  banda    seguridad          red");
        for r in redes {
            let marca = if r.conectada { "*" } else if r.guardada != 0 { "+" } else { " " };
            let nombre = if r.ssid.is_empty() { String::from("(oculta)") } else { mando::nombre(&r.ssid) };
            self.linea(es, &format!("{} {:>3}%   {:<8} {:<18} {}", marca, r.calidad, mando::banda(r.mhz), r.seguridad, nombre));
        }
        self.linea(es, "* conectada, + guardada");
        Ok(())
    }

    fn wifi_leer_archivo(&self, ruta: Option<&str>) -> Result<Vec<u8>, String> {
        let Some(ruta) = ruta else { return Ok(Vec::new()) };
        let ruta = self.ruta(ruta);
        self.fs().leer_todo(&ruta).map_err(|f| format!("{}: {}", ruta, f))
    }

    fn wifi_pedir_clave(&mut self, a: &Argumentos, pregunta: &str) -> Result<Vec<u8>, String> {
        Ok(self.consola.secreto(pregunta, !a.marca("--mostrar"))?.0.clone())
    }

    fn wifi_conectar(&mut self, w: &Cliente, a: &Argumentos, nombre: &str, es: &mut Es) -> Hecho {
        let t = self.wifi_tarjeta(w, a)?;
        let ssid = nombre.as_bytes().to_vec();
        let oculta = a.marca("--oculta");
        let mut vista: Option<RedVista> = w.redes(t.id).map_err(mal)?.into_iter().find(|r| r.ssid == ssid);
        let guardada = w.guardadas().map_err(mal)?.into_iter().find(|g| g.perfil.ssid == ssid);
        // Sin nada que cambiar, la guardada tal cual.
        let sin_opciones = a.marcas.iter().all(|m| m == "--mostrar") && a.valores.iter().all(|v| v.0 == "--tarjeta");
        if let Some(g) = &guardada
            && sin_opciones
        {
            w.conectar_guardada(t.id, g.id).map_err(|f| mando::explicar(&f.texto))?;
            return self.wifi_esperar(w, t.id, es);
        }
        if vista.is_none() && guardada.is_none() && !oculta {
            self.wifi_buscar(w, t.id)?;
            vista = w.redes(t.id).map_err(mal)?.into_iter().find(|r| r.ssid == ssid);
            if vista.is_none() {
                return Err(format!("«{}» no está a la vista; si no dice su nombre, agregue --oculta", nombre));
            }
        }
        let clase = if a.valor("--usuario").is_some() || a.valor("--certificado").is_some() {
            Clase::Empresa
        } else if a.marca("--abierta") {
            Clase::Abierta
        } else if a.marca("--wep") {
            Clase::Wep
        } else {
            vista.as_ref().map(|r| r.clase).or(guardada.as_ref().map(|g| g.perfil.clase)).unwrap_or(Clase::Personal)
        };
        let mut perfil = match guardada {
            Some(g) if g.perfil.clase == clase => g.perfil,
            _ => Perfil {
                ssid,
                clase,
                automatica: true,
                mac_propia: self.configuracion.leer("wifi.mac_aleatoria").is_ok_and(|v| v == "si"),
                ..Perfil::default()
            },
        };
        perfil.oculta |= oculta;
        if let Some(b) = a.numero("--banda")? {
            perfil.banda = b;
        }
        if let Some(t) = a.valor("--bssid") {
            perfil.bssid = Some(leer_mac(t).ok_or_else(|| format!("«{}» no es una dirección de punto de acceso", t))?);
        }
        if let Some(t) = a.valor("--identificador") {
            perfil.identificador = t.to_string();
        }
        if let Some(n) = a.valor("--prioridad") {
            perfil.prioridad = n.parse().map_err(|_| format!("«{}» no es un número", n))?;
        }
        if clase == Clase::Empresa {
            self.wifi_empresa(a, &mut perfil.empresa)?;
        }
        // Con certificado propio la contraseña es, si acaso, la de su clave.
        let con_certificado = !perfil.empresa.certificado.is_empty();
        let sin_guardar = w.guardadas().map_err(mal)?.iter().all(|g| g.perfil.ssid != perfil.ssid || g.perfil.clase != clase);
        if clase != Clase::Abierta && (a.marca("--preguntar") || (sin_guardar && !con_certificado)) {
            perfil.contrasena = self.wifi_pedir_clave(a, "Contraseña: ")?;
        }
        let hecho = w.conectar(t.id, &perfil, !a.marca("--no-guardar"));
        entorno::llamar::borrar(&mut perfil.contrasena);
        entorno::llamar::borrar(&mut perfil.empresa.certificado);
        hecho.map_err(|f| mando::explicar(&f.texto))?;
        self.wifi_esperar(w, t.id, es)
    }

    fn wifi_empresa(&mut self, a: &Argumentos, e: &mut Empresa) -> Hecho {
        if let Some(t) = a.valor("--usuario") {
            e.usuario = t.to_string();
        }
        if let Some(t) = a.valor("--anonima") {
            e.anonima = t.to_string();
        }
        if let Some(t) = a.valor("--metodo") {
            e.metodo = posicion(&mando::METODOS, t, "--metodo")?;
        }
        if let Some(t) = a.valor("--interno") {
            e.interno = posicion(&mando::INTERNOS, t, "--interno")?;
        }
        if let Some(t) = a.valor("--servidor") {
            e.servidor = t.to_string();
        }
        if let Some(t) = a.valor("--huella") {
            e.huella = mando::leer_huella(t).ok_or_else(|| String::from("--huella son 64 cifras hexadecimales"))?;
        }
        if a.valor("--certificado").is_some() {
            e.certificado = self.wifi_leer_archivo(a.valor("--certificado"))?;
        }
        if a.valor("--raices").is_some() {
            e.raices = self.wifi_leer_archivo(a.valor("--raices"))?;
        }
        Ok(())
    }

    /// Sigue la conexión hasta que quede con dirección, falle o pase el plazo.
    fn wifi_esperar(&mut self, w: &Cliente, tarjeta: u32, es: &mut Es) -> Hecho {
        let limite = monotonico() + PLAZO_CONEXION;
        let mut fase = None;
        let mut e = Estado::default();
        while monotonico() < limite {
            self.consola.seguir()?;
            nv::hilo::dormir_ns(MEDIO_SEGUNDO);
            e = w.estado(tarjeta).map_err(mal)?;
            if fase != Some(e.fase) {
                fase = Some(e.fase);
                self.linea(es, mando::fase(e.fase));
            }
            if e.fase == Fase::Conectada && (e.direccion != [0; 4] || !e.fallo.is_empty()) {
                break;
            }
            if e.fase != Fase::Conectada && !e.fallo.is_empty() {
                return Err(mando::explicar(&e.fallo));
            }
        }
        for renglon in mando::detalles(&e) {
            self.linea(es, &renglon);
        }
        if e.fase != Fase::Conectada {
            return Err(String::from("no se llegó a conectar en el plazo; se sigue intentando (ver «wifi estado»)"));
        }
        Ok(())
    }

    /// Las guardadas con ese nombre (puede haber una de cada clase).
    fn wifi_guardada(&self, w: &Cliente, nombre: &str) -> Result<Vec<Guardada>, String> {
        let v: Vec<Guardada> = w.guardadas().map_err(mal)?.into_iter().filter(|g| g.perfil.ssid == nombre.as_bytes()).collect();
        if v.is_empty() {
            return Err(format!("«{}» no está guardada (ver «wifi guardadas»)", nombre));
        }
        Ok(v)
    }

    fn wifi_ajustar(&self, w: &Cliente, nombre: &str, cambio: impl Fn(&mut AjustesRed)) -> Hecho {
        for g in self.wifi_guardada(w, nombre)? {
            let mut x = w.ajustes(g.id).map_err(mal)?;
            cambio(&mut x);
            w.fijar_ajustes(g.id, &x).map_err(mal)?;
        }
        Ok(())
    }

    fn wifi_guardadas(&mut self, w: &Cliente, es: &mut Es) -> Hecho {
        let todas = w.guardadas().map_err(mal)?;
        if todas.is_empty() {
            self.linea(es, "no hay redes guardadas");
        }
        for g in todas {
            let x = w.ajustes(g.id).map_err(mal)?;
            let ip = if x.fija { format!("{}/{}", mando::texto_ip(&x.direccion), x.prefijo) } else { String::from("auto") };
            let dns: Vec<String> = x.dns.iter().map(mando::texto_ip).collect();
            self.linea(
                es,
                &format!(
                    "{}: {}, prioridad {}, {}{}{}{}, IP {}, DNS {}",
                    mando::nombre(&g.perfil.ssid),
                    mando::clase(g.perfil.clase),
                    g.perfil.prioridad,
                    if g.perfil.automatica { "se conecta sola" } else { "no se conecta sola" },
                    if g.perfil.oculta { ", oculta" } else { "" },
                    if g.perfil.mac_propia { ", MAC aleatoria" } else { "" },
                    if x.medida { ", medida" } else { "" },
                    ip,
                    if dns.is_empty() { String::from("auto") } else { dns.join(" ") },
                ),
            );
            if !g.fallo.is_empty() {
                self.linea(es, &format!("  último fallo: {}", mando::explicar(&g.fallo)));
            }
        }
        Ok(())
    }

    fn wifi_punto(&mut self, w: &Cliente, a: &Argumentos, resto: &[&str], es: &mut Es) -> Hecho {
        let t = self.wifi_tarjeta(w, a)?;
        match resto[..] {
            ["iniciar", nombre] => {
                if !t.punto_acceso {
                    return Err(String::from("esta tarjeta no puede ser punto de acceso"));
                }
                let mut p = PuntoAcceso {
                    ssid: nombre.as_bytes().to_vec(),
                    oculta: a.marca("--oculta"),
                    aislar: a.marca("--aislar"),
                    banda: a.numero("--banda")?.unwrap_or(0),
                    mhz: a.numero("--canal")?.unwrap_or(0),
                    ancho: a.numero("--ancho")?.unwrap_or(0),
                    ..PuntoAcceso::default()
                };
                if let Some(s) = a.valor("--seguridad") {
                    p.seguridad = posicion(&mando::SEGURIDADES_PUNTO, s, "--seguridad")?;
                }
                if !a.marca("--abierta") {
                    p.contrasena = self.wifi_pedir_clave(a, "Contraseña del punto (8 letras o más): ")?;
                    if p.contrasena.is_empty() {
                        return Err(String::from("sin contraseña no se inicia; para una red abierta, --abierta"));
                    }
                }
                let hecho = w.punto(t.id, &p);
                entorno::llamar::borrar(&mut p.contrasena);
                hecho.map_err(|f| mando::explicar(&f.texto))?;
                self.linea(es, "punto de acceso iniciado; comparte la conexión de esta máquina (IPv4)");
                Ok(())
            }
            ["parar"] => w.quitar_punto(t.id).map_err(mal),
            [] | ["estaciones"] => {
                let lista = w.estaciones(t.id).map_err(mal)?;
                if lista.is_empty() {
                    self.linea(es, "no hay nadie unido");
                }
                for x in lista {
                    self.linea(es, &format!("{}  {} dBm, {} s, {} KiB recibidos, {} KiB enviados", mando::texto_mac(&x.mac), x.senal, x.desde_s, x.bytes_rx / 1024, x.bytes_tx / 1024));
                }
                Ok(())
            }
            ["expulsar", mac] => {
                let mac = leer_mac(mac).ok_or_else(|| format!("«{}» no es una dirección MAC", mac))?;
                w.expulsar(t.id, &mac).map_err(mal)
            }
            _ => Err(String::from("uso: wifi punto iniciar <nombre> | parar | estaciones | expulsar <mac>")),
        }
    }
}
