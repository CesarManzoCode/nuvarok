//! Los periféricos desde la consola: `periferico` (qué hay y qué se permite),
//! `serie` (una terminal en un puerto serie), `tarjeta` (lectura, PIV y
//! OpenPGP), `nfc` (etiquetas NDEF) y `fido` (llaves de seguridad). Cada una
//! abre la función en `buses`, la usa y la suelta.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use buses::periferico::Cliente;
use controlador::Fallo;
use controlador::familias::periferico::{
    Clase, EstadoRanura, Etiqueta, Flujo, LectorNfc, LectorTarjetas, LlaveFido, ModoSerial, Paradas, Paridad, PuertoSerial,
};
use entorno::ancla::proteccion;
use entorno::terminal::tecla;
use entorno::{Tecla, sesion};
use fido2::{ctap2, gestion, huellas, pin, u2f};
use tarjetas::{Tarjeta, claves, openpgp, piv};

use crate::consola::CORTADO;
use crate::shell::{Es, Hecho, Shell};

/// Lo que se espera a que acerquen una etiqueta.
const PLAZO_ETIQUETA_MS: u32 = 15_000;
/// Lo que se espera a que lean la etiqueta emulada.
const PLAZO_EMULAR_MS: u32 = 30_000;

const USO_SERIE: &str = "uso: serie [puerto] [baudios] [--bits 5..8] [--paridad ninguna|impar|par|marca|espacio]\n     [--paradas 1|1.5|2] [--flujo no|rtscts|dtrdsr|xonxoff] [--fin cr|lf|crlf] [--eco]";

fn texto_fallo(f: Fallo) -> String {
    f.to_string()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

fn de_hex(s: &str) -> Result<Vec<u8>, String> {
    let limpio: Vec<u8> = s.bytes().filter(|c| !matches!(c, b' ' | b':')).collect();
    if limpio.len() % 2 != 0 {
        return Err(String::from("el hexadecimal va de dos en dos cifras"));
    }
    limpio
        .chunks(2)
        .map(|par| {
            core::str::from_utf8(par).ok().and_then(|t| u8::from_str_radix(t, 16).ok()).ok_or_else(|| format!("«{}» no es hexadecimal", s))
        })
        .collect()
}

/// Los bytes que manda una tecla a un puerto serie.
fn bytes_de_tecla(t: &Tecla, fin: &[u8]) -> Vec<u8> {
    let secuencia: &[u8] = match t.codigo {
        tecla::ENTRAR | tecla::ENTRAR_NUM => fin,
        tecla::RETROCESO => &[0x7f],
        tecla::TABULADOR => &[0x09],
        tecla::ESCAPE => &[0x1b],
        tecla::ARRIBA => b"\x1b[A",
        tecla::ABAJO => b"\x1b[B",
        tecla::DERECHA => b"\x1b[C",
        tecla::IZQUIERDA => b"\x1b[D",
        tecla::INICIO => b"\x1b[H",
        tecla::FIN => b"\x1b[F",
        tecla::INSERTAR => b"\x1b[2~",
        tecla::SUPRIMIR => b"\x1b[3~",
        tecla::RE_PAG => b"\x1b[5~",
        tecla::AV_PAG => b"\x1b[6~",
        _ => {
            let Some(c) = t.caracter else { return Vec::new() };
            if t.ctrl {
                // Los caracteres de control de ASCII.
                return match c.to_ascii_uppercase() {
                    c @ '@'..='_' => alloc::vec![c as u8 & 0x1f],
                    ' ' => alloc::vec![0],
                    _ => Vec::new(),
                };
            }
            let mut b = [0; 4];
            return c.encode_utf8(&mut b).as_bytes().to_vec();
        }
    };
    secuencia.to_vec()
}

/// Saca de `resto` todo el texto completo; un carácter a medias se queda.
fn texto_recibido(resto: &mut Vec<u8>) -> String {
    let mut salida = String::new();
    loop {
        match core::str::from_utf8(resto) {
            Ok(t) => {
                salida.push_str(t);
                resto.clear();
                return salida;
            }
            Err(e) => {
                let bien = e.valid_up_to();
                salida.push_str(&String::from_utf8_lossy(resto.get(..bien).unwrap_or_default()));
                let malo = e.error_len();
                resto.drain(..bien + malo.unwrap_or(0));
                match malo {
                    Some(_) => salida.push('\u{fffd}'),
                    // El final es un carácter que aún no llegó entero.
                    None => return salida,
                }
            }
        }
    }
}

impl Shell {
    fn perifericos(&self) -> Result<Cliente, String> {
        let canal = self.sistema.canal(sesion::BUSES).map_err(|f| f.to_string())?;
        Ok(Cliente::nuevo(canal))
    }

    /// El nombre pedido, o el único (el primero permitido) de su clase. Si el
    /// primer argumento es el nombre de una función de la clase, se consume.
    fn elegir<'a>(&self, c: &Cliente, clase: Clase, args: &'a [String]) -> Result<(String, &'a [String]), String> {
        let hay = c.listar().map_err(texto_fallo)?;
        if let Some((primero, resto)) = args.split_first()
            && hay.iter().any(|e| e.clase == clase && e.nombre == *primero)
        {
            return Ok((primero.clone(), resto));
        }
        let libre = hay.iter().find(|e| e.clase == clase && !e.negada && !e.ocupada);
        match libre.or_else(|| hay.iter().find(|e| e.clase == clase)) {
            Some(e) => Ok((e.nombre.clone(), args)),
            None => Err(format!("no hay ningún periférico de clase «{}» («periferico lista» dice los que hay)", clase.nombre())),
        }
    }

    /// Ver y usar es de todos; negar, permitir y leer el diario de un
    /// controlador piden la conexión entera, que `sistema` solo da con el super
    /// sudo levantado.
    pub fn orden_periferico(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let palabras: Vec<&str> = args.iter().map(String::as_str).collect();
        let abierto = self.ancla.estado().is_ok_and(|e| e.abiertas() & proteccion::APARATOS != 0);
        match palabras[..] {
            [] | ["lista"] if !abierto => {
                for e in self.perifericos()?.listar().map_err(texto_fallo)? {
                    let estado = if e.negada { "negado" } else if e.ocupada { "en uso" } else { "libre" };
                    self.linea(es, &format!("{:<10} {:<10} {:<8} {}", e.nombre, e.clase.nombre(), estado, e.descripcion));
                }
                self.linea(es, "(con lo negado y el diario: «super-sudo periferico»)");
            }
            ["cancelar", nombre] => {
                self.perifericos()?.cancelar(nombre).map_err(texto_fallo)?;
                self.linea(es, "cancelado");
            }
            [] | ["lista"] | ["negar" | "permitir", ..] | ["diario", ..] => {
                let canal = self
                    .sistema
                    .canal(sesion::BUSES_ENTERO)
                    .map_err(|f| format!("{} (con «super-sudo periferico {}»)", f, args.join(" ")))?;
                let linea = format!("periferico {}", args.join(" "));
                let texto = buses::Cliente::nuevo(canal).orden(linea.trim()).map_err(|e| format!("buses: {}", e.nombre()))?;
                self.di(es, &texto);
                if !texto.ends_with('\n') {
                    self.di(es, "\n");
                }
            }
            _ => return Err(String::from("uso: periferico [lista] | negar X | permitir X | cancelar <nombre> | diario <nombre>")),
        }
        Ok(())
    }

    // ---- serie -------------------------------------------------------------

    pub fn orden_serie(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let c = self.perifericos()?;
        if args.first().is_some_and(|a| a == "lista") {
            for e in c.listar().map_err(texto_fallo)?.iter().filter(|e| e.clase == Clase::Serie) {
                let estado = if e.negada { "negado" } else if e.ocupada { "en uso" } else { "libre" };
                self.linea(es, &format!("{:<10} {:<8} {}", e.nombre, estado, e.descripcion));
            }
            return Ok(());
        }
        let (nombre, resto) = self.elegir(&c, Clase::Serie, args)?;
        let puerto = c.serie(&nombre).map_err(texto_fallo)?;
        let mut modo: ModoSerial = puerto.modo();
        let mut fin: &[u8] = b"\r";
        let mut eco = false;
        let mut i = resto.iter();
        while let Some(a) = i.next() {
            let mut valor = || i.next().map(String::as_str).ok_or_else(|| format!("a {} le falta su valor", a));
            match a.as_str() {
                "--bits" => modo.bits = valor()?.parse::<u8>().ok().filter(|b| (5..=8).contains(b)).ok_or(USO_SERIE)?,
                "--paridad" => {
                    modo.paridad = match valor()? {
                        "ninguna" => Paridad::Ninguna,
                        "impar" => Paridad::Impar,
                        "par" => Paridad::Par,
                        "marca" => Paridad::Marca,
                        "espacio" => Paridad::Espacio,
                        _ => return Err(String::from(USO_SERIE)),
                    }
                }
                "--paradas" => {
                    modo.paradas = match valor()? {
                        "1" => Paradas::Una,
                        "1.5" => Paradas::UnaYMedia,
                        "2" => Paradas::Dos,
                        _ => return Err(String::from(USO_SERIE)),
                    }
                }
                "--flujo" => {
                    modo.flujo = match valor()? {
                        "no" => Flujo::Ninguno,
                        "rtscts" => Flujo::RtsCts,
                        "dtrdsr" => Flujo::DtrDsr,
                        "xonxoff" => Flujo::XonXoff,
                        _ => return Err(String::from(USO_SERIE)),
                    }
                }
                "--fin" => {
                    fin = match valor()? {
                        "cr" => b"\r",
                        "lf" => b"\n",
                        "crlf" => b"\r\n",
                        _ => return Err(String::from(USO_SERIE)),
                    }
                }
                "--eco" => eco = true,
                n => modo.baudios = n.parse::<u32>().ok().filter(|&b| b > 0).ok_or(USO_SERIE)?,
            }
        }
        let quedo = puerto.fijar_modo(modo).map_err(texto_fallo)?;

        // Con «|» o «<» se manda eso y se recoge lo que conteste.
        if let Some(entrada) = es.entrada.take() {
            puerto.escribir(&entrada, 10_000).map_err(texto_fallo)?;
            let mut destino = [0; 512];
            let mut resto = Vec::new();
            loop {
                self.consola.seguir()?;
                let n = puerto.leer(&mut destino, 1_000).map_err(texto_fallo)?;
                if n == 0 {
                    break;
                }
                resto.extend_from_slice(destino.get(..n).unwrap_or_default());
                let t = texto_recibido(&mut resto);
                self.di(es, &t);
            }
            return Ok(());
        }
        if self.consola.terminal.is_none() {
            return Err(String::from("sin terminal solo se puede mandar algo con «|» o «<»"));
        }
        self.consola.escribir(&format!("{} a {} baudios. Para salir: ctrl+a y luego x (ctrl+a dos veces manda ctrl+a).\n", nombre, quedo.baudios));
        self.terminal_serie(&puerto, fin, eco)
    }

    fn terminal_serie(&mut self, puerto: &dyn PuertoSerial, fin: &[u8], eco: bool) -> Hecho {
        let mut destino = [0; 1024];
        let mut resto = Vec::new();
        let mut escape = false;
        loop {
            while let Some(t) = self.consola.tecla_ya() {
                if escape {
                    escape = false;
                    if t.caracter.is_some_and(|c| c.eq_ignore_ascii_case(&'x')) {
                        self.consola.escribir("\n");
                        return Ok(());
                    }
                    // Cualquier otra tras ctrl+a: ctrl+a ctrl+a manda uno.
                    if !t.es_ctrl('a') {
                        continue;
                    }
                } else if t.es_ctrl('a') {
                    escape = true;
                    continue;
                }
                let b = bytes_de_tecla(&t, fin);
                if b.is_empty() {
                    continue;
                }
                puerto.escribir(&b, 2_000).map_err(texto_fallo)?;
                if eco {
                    let visto = if b == fin { String::from("\n") } else { String::from_utf8_lossy(&b).into_owned() };
                    self.consola.escribir(&visto);
                }
            }
            let n = puerto.leer(&mut destino, 20).map_err(texto_fallo)?;
            if n > 0 {
                resto.extend_from_slice(destino.get(..n).unwrap_or_default());
                let t = texto_recibido(&mut resto);
                self.consola.escribir(&t);
            }
        }
    }

    // ---- tarjeta -----------------------------------------------------------

    pub fn orden_tarjeta(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let c = self.perifericos()?;
        let (verbo, resto) = args.split_first().map_or(("ver", args), |(v, r)| (v.as_str(), r));
        let (nombre, resto) = self.elegir(&c, Clase::Tarjetas, resto)?;
        let lector = c.tarjetas(&nombre).map_err(texto_fallo)?;
        let info = lector.info();
        let mut ranura = None;
        for r in 0..info.ranuras.max(1) {
            let estado = lector.estado(r).map_err(texto_fallo)?;
            if verbo == "ver" {
                let que = match estado {
                    EstadoRanura::Vacia => "vacía",
                    EstadoRanura::Presente => "con una tarjeta",
                    EstadoRanura::Activa => "con una tarjeta encendida",
                };
                self.linea(es, &format!("{} ({}), ranura {}: {}", nombre, info.nombre, r, que));
            }
            if estado != EstadoRanura::Vacia && ranura.is_none() {
                ranura = Some(r);
            }
        }
        if verbo == "ver" {
            return Ok(());
        }
        let ranura = ranura.ok_or_else(|| format!("no hay ninguna tarjeta en {}", nombre))?;
        let hecho = self.con_tarjeta(&lector, ranura, verbo, resto, es);
        let apagada = lector.apagar(ranura).map_err(texto_fallo);
        hecho.and(apagada)
    }

    fn con_tarjeta(&mut self, lector: &dyn LectorTarjetas, ranura: u8, verbo: &str, args: &[String], es: &mut Es) -> Hecho {
        let tarjeta = Tarjeta::encender(lector, ranura).map_err(texto_fallo)?;
        match verbo {
            "leer" => {
                self.linea(es, &format!("ATR: {}", hex(tarjeta.atr())));
                match piv::Piv::abrir(&tarjeta) {
                    Ok(_) => self.linea(es, "tiene la aplicación PIV («tarjeta piv»)"),
                    Err(f) => self.linea(es, &format!("sin PIV: {}", f)),
                }
                match openpgp::OpenPgp::abrir(&tarjeta) {
                    Ok(_) => self.linea(es, "tiene la aplicación OpenPGP («tarjeta openpgp»)"),
                    Err(f) => self.linea(es, &format!("sin OpenPGP: {}", f)),
                }
                Ok(())
            }
            "apdu" => {
                if args.is_empty() {
                    return Err(String::from("uso: tarjeta apdu [lector] <hex> [hex…]"));
                }
                for a in args {
                    let apdu = de_hex(a)?;
                    let r = lector.transmitir(ranura, &apdu, 30_000).map_err(texto_fallo)?;
                    self.linea(es, &hex(&r));
                }
                Ok(())
            }
            "piv" => self.tarjeta_piv(&tarjeta, args, es),
            "openpgp" => self.tarjeta_openpgp(&tarjeta, args, es),
            _ => Err(String::from("uso: tarjeta [ver|leer|apdu|piv|openpgp] [lector] …")),
        }
    }

    fn pin_de(&self, pregunta: &str) -> Result<String, String> {
        let c = self.consola.clave(pregunta)?;
        core::str::from_utf8(&c.0).map(String::from).map_err(|_| String::from("tiene que ser texto"))
    }

    fn pin_nuevo(&self, que: &str) -> Result<String, String> {
        let c = self.consola.clave_nueva(que)?;
        core::str::from_utf8(&c.0).map(String::from).map_err(|_| String::from("tiene que ser texto"))
    }

    fn tarjeta_piv(&mut self, tarjeta: &Tarjeta<'_>, args: &[String], es: &mut Es) -> Hecho {
        const USO: &str = "uso: tarjeta piv [lector] [info | certificado <cuál> [archivo] | poner <cuál> <certificado.der> | generar <cuál> <rsa2048|p256|p384>\n     | pin | puk | desbloquear]   (cuál: autenticacion, firma, cifrado o tarjeta)";
        let cual = |t: &str| match t {
            "autenticacion" => Ok(piv::Clave::Autenticacion),
            "firma" => Ok(piv::Clave::Firma),
            "cifrado" => Ok(piv::Clave::Cifrado),
            "tarjeta" => Ok(piv::Clave::TarjetaSola),
            _ => Err(String::from(USO)),
        };
        let p = piv::Piv::abrir(tarjeta).map_err(texto_fallo)?;
        let v: Vec<&str> = args.iter().map(String::as_str).collect();
        match v.as_slice() {
            [] | ["info"] => {
                match p.intentos() {
                    Ok(Some(n)) => self.linea(es, &format!("intentos de PIN: {}", n)),
                    Ok(None) => self.linea(es, "PIN ya verificado"),
                    Err(f) => self.linea(es, &format!("intentos de PIN: {}", f)),
                }
                match p.leer(piv::objeto::CHUID) {
                    Ok(d) => self.linea(es, &format!("CHUID: {}", hex(&d))),
                    Err(f) => self.linea(es, &format!("CHUID: {}", f)),
                }
                for n in ["autenticacion", "firma", "cifrado", "tarjeta"] {
                    match p.certificado(cual(n)?) {
                        Ok(d) => self.linea(es, &format!("certificado de {}: {} bytes", n, d.len())),
                        Err(f) => self.linea(es, &format!("certificado de {}: {}", n, f)),
                    }
                }
                Ok(())
            }
            ["certificado", n, rest @ ..] => {
                let der = p.certificado(cual(n)?).map_err(texto_fallo)?;
                match rest {
                    [archivo] => {
                        let ruta = self.ruta(archivo);
                        self.fs().escribir_archivo(&ruta, &der, 0o644).map_err(|e| format!("{}: {}", ruta, e))
                    }
                    [] => {
                        self.linea(es, &hex(&der));
                        Ok(())
                    }
                    _ => Err(String::from(USO)),
                }
            }
            ["poner", n, archivo] => {
                let cual = cual(n)?;
                let ruta = self.ruta(archivo);
                let der = self.fs().leer_todo(&ruta).map_err(|e| format!("{}: {}", ruta, e))?;
                if der.first() != Some(&0x30) {
                    return Err(format!("{}: no es un certificado en DER", ruta));
                }
                self.administrar_piv(&p)?;
                p.escribir_certificado(cual, &der).map_err(texto_fallo)
            }
            ["generar", n, algoritmo] => {
                let cual = cual(n)?;
                let algoritmo = match *algoritmo {
                    "rsa2048" => piv::Algoritmo::Rsa2048,
                    "p256" => piv::Algoritmo::EccP256,
                    "p384" => piv::Algoritmo::EccP384,
                    _ => return Err(String::from(USO)),
                };
                self.consola.confirmar(&format!("La clave de {} que hubiera en la tarjeta se pierde para siempre.", n))?;
                self.administrar_piv(&p)?;
                self.consola.escribir("generando en la tarjeta…\n");
                match p.generar(cual, algoritmo).map_err(texto_fallo)? {
                    piv::Publica::Rsa { modulo, exponente } => {
                        self.linea(es, &format!("módulo: {}", hex(&modulo)));
                        self.linea(es, &format!("exponente: {}", hex(&exponente)));
                    }
                    piv::Publica::Ecc(punto) => self.linea(es, &format!("punto: {}", hex(&punto))),
                }
                Ok(())
            }
            ["pin"] => {
                let actual = self.pin_de("PIN actual: ")?;
                let nuevo = self.pin_nuevo("PIN nuevo")?;
                p.cambiar_pin(actual.as_bytes(), nuevo.as_bytes()).map_err(texto_fallo)
            }
            ["puk"] => {
                let actual = self.pin_de("PUK actual: ")?;
                let nuevo = self.pin_nuevo("PUK nuevo")?;
                p.cambiar_puk(actual.as_bytes(), nuevo.as_bytes()).map_err(texto_fallo)
            }
            ["desbloquear"] => {
                let puk = self.pin_de("PUK: ")?;
                let nuevo = self.pin_nuevo("PIN nuevo")?;
                p.desbloquear(puk.as_bytes(), nuevo.as_bytes()).map_err(texto_fallo)
            }
            _ => Err(String::from(USO)),
        }
    }

    /// Pide la clave de administración y prueba los algoritmos de su largo.
    fn administrar_piv(&mut self, p: &piv::Piv<'_, '_>) -> Hecho {
        let escrita = self.pin_de("clave de administración (hexadecimal): ")?;
        let clave = de_hex(&escrita)?;
        let mut ultimo = String::from("la clave de administración tiene 16, 24 o 32 bytes");
        for &a in piv::Administracion::posibles(clave.len()) {
            match p.administrar(a, &clave) {
                Ok(()) => return Ok(()),
                Err(f) => ultimo = f.to_string(),
            }
        }
        Err(ultimo)
    }

    fn tarjeta_openpgp(&mut self, tarjeta: &Tarjeta<'_>, args: &[String], es: &mut Es) -> Hecho {
        const USO: &str = "uso: tarjeta openpgp [lector] [info | publica <cuál> | generar <cuál> | importar <cuál> <clave.pem> | pin | pin-admin | desbloquear]\n     (cuál: firma, descifrado o autenticacion)";
        let cual = |t: &str| match t {
            "firma" => Ok(openpgp::Clave::Firma),
            "descifrado" => Ok(openpgp::Clave::Descifrado),
            "autenticacion" => Ok(openpgp::Clave::Autenticacion),
            _ => Err(String::from(USO)),
        };
        let p = openpgp::OpenPgp::abrir(tarjeta).map_err(texto_fallo)?;
        let v: Vec<&str> = args.iter().map(String::as_str).collect();
        match v.as_slice() {
            [] | ["info"] => {
                self.linea(es, &format!("identificador: {}", hex(&p.identificador().map_err(texto_fallo)?)));
                match p.titular() {
                    Ok(t) => self.linea(es, &format!("titular: {} ({})", t.nombre, t.idioma)),
                    Err(f) => self.linea(es, &format!("titular: {}", f)),
                }
                match p.firmas_hechas() {
                    Ok(n) => self.linea(es, &format!("firmas hechas: {}", n)),
                    Err(f) => self.linea(es, &format!("firmas hechas: {}", f)),
                }
                for (nombre, pin) in [("firmar", openpgp::Pin::Firmar), ("usar", openpgp::Pin::Usar), ("administrar", openpgp::Pin::Administrar)] {
                    match p.intentos(pin) {
                        Ok(Some(n)) => self.linea(es, &format!("intentos del PIN de {}: {}", nombre, n)),
                        Ok(None) => self.linea(es, &format!("PIN de {}: ya verificado", nombre)),
                        Err(f) => self.linea(es, &format!("PIN de {}: {}", nombre, f)),
                    }
                }
                Ok(())
            }
            ["publica", n] => {
                let publica = p.publica(cual(n)?).map_err(texto_fallo)?;
                self.publica_openpgp(es, publica);
                Ok(())
            }
            ["generar", n] => {
                let cual = cual(n)?;
                self.consola.confirmar(&format!("La clave de {} que hubiera en la tarjeta se pierde para siempre.", n))?;
                let admin = self.pin_de("PIN de administración: ")?;
                p.verificar(openpgp::Pin::Administrar, admin.as_bytes()).map_err(texto_fallo)?;
                self.consola.escribir("generando en la tarjeta…\n");
                let publica = p.generar(cual).map_err(texto_fallo)?;
                self.publica_openpgp(es, publica);
                Ok(())
            }
            ["importar", n, archivo] => {
                let cual = cual(n)?;
                let ruta = self.ruta(archivo);
                let datos = self.fs().leer_todo(&ruta).map_err(|e| format!("{}: {}", ruta, e))?;
                let privada = claves::leer(&datos).map_err(texto_fallo)?;
                self.consola.confirmar(&format!("La clave de {} que hubiera en la tarjeta se pierde para siempre.", n))?;
                let admin = self.pin_de("PIN de administración: ")?;
                p.verificar(openpgp::Pin::Administrar, admin.as_bytes()).map_err(texto_fallo)?;
                let creada = u32::try_from(nv::tiempo::pared() / 1_000_000_000).unwrap_or(0);
                p.importar(cual, &privada, creada).map_err(texto_fallo)?;
                let huella = openpgp::huella(cual, &privada, creada);
                self.linea(es, &format!("importada; huella {}", hex(&huella)));
                Ok(())
            }
            ["pin"] => {
                let actual = self.pin_de("PIN actual: ")?;
                let nuevo = self.pin_nuevo("PIN nuevo")?;
                p.cambiar(openpgp::Pin::Firmar, actual.as_bytes(), nuevo.as_bytes()).map_err(texto_fallo)
            }
            ["pin-admin"] => {
                let actual = self.pin_de("PIN de administración actual: ")?;
                let nuevo = self.pin_nuevo("PIN de administración nuevo")?;
                p.cambiar(openpgp::Pin::Administrar, actual.as_bytes(), nuevo.as_bytes()).map_err(texto_fallo)
            }
            ["desbloquear"] => {
                let admin = self.pin_de("PIN de administración: ")?;
                p.verificar(openpgp::Pin::Administrar, admin.as_bytes()).map_err(texto_fallo)?;
                let nuevo = self.pin_nuevo("PIN nuevo")?;
                p.desbloquear(None, nuevo.as_bytes()).map_err(texto_fallo)
            }
            _ => Err(String::from(USO)),
        }
    }

    fn publica_openpgp(&self, es: &mut Es, publica: piv::Publica) {
        match publica {
            piv::Publica::Rsa { modulo, exponente } => {
                self.linea(es, &format!("módulo: {}", hex(&modulo)));
                self.linea(es, &format!("exponente: {}", hex(&exponente)));
            }
            piv::Publica::Ecc(punto) => self.linea(es, &format!("punto: {}", hex(&punto))),
        }
    }

    // ---- nfc ---------------------------------------------------------------

    pub fn orden_nfc(&mut self, args: &[String], es: &mut Es) -> Hecho {
        const USO: &str = "uso: nfc [leer [lector] | escribir [lector] <qué> | emular [lector] <qué>]\n     (qué: texto <texto…> | uri <uri> | mime <tipo> <archivo> | vacio)";
        let c = self.perifericos()?;
        let (verbo, resto) = args.split_first().map_or(("leer", args), |(v, r)| (v.as_str(), r));
        if !matches!(verbo, "leer" | "escribir" | "emular") {
            return Err(String::from(USO));
        }
        let (nombre, resto) = self.elegir(&c, Clase::Nfc, resto)?;
        // El mensaje se arma antes de pedir que acerquen nada.
        let mensaje = if verbo == "leer" { None } else { Some(self.mensaje_ndef(resto, es, USO)?) };
        let lector = c.nfc(&nombre).map_err(texto_fallo)?;
        let hecho = match (verbo, mensaje) {
            ("emular", Some(m)) => {
                self.consola.escribir("presentándose como etiqueta; acerque el otro aparato…\n");
                let leida = lector.emular(&m, PLAZO_EMULAR_MS).map_err(texto_fallo);
                leida.map(|l| self.linea(es, if l { "la leyeron" } else { "nadie la leyó" }))
            }
            (_, mensaje) => self.con_etiqueta(&lector, mensaje.as_deref(), es),
        };
        let soltada = lector.soltar().map_err(texto_fallo);
        hecho.and(soltada)
    }

    fn mensaje_ndef(&self, args: &[String], es: &mut Es, uso: &str) -> Result<Vec<u8>, String> {
        use nfc::ndef::Registro;
        let registro = match args {
            [que, resto @ ..] if que == "texto" => {
                let texto = match es.entrada.take() {
                    Some(e) if resto.is_empty() => String::from_utf8(e).map_err(|_| String::from("la entrada no es texto"))?,
                    _ if !resto.is_empty() => resto.join(" "),
                    _ => return Err(String::from(uso)),
                };
                Registro::texto("es", &texto)
            }
            [que, uri] if que == "uri" => Registro::uri(uri),
            [que, tipo, archivo] if que == "mime" => {
                let ruta = self.ruta(archivo);
                Registro::mime(tipo, self.fs().leer_todo(&ruta).map_err(|e| format!("{}: {}", ruta, e))?)
            }
            [que] if que == "vacio" => Registro::default(),
            _ => return Err(String::from(uso)),
        };
        Ok(nfc::ndef::escribir(&[registro]))
    }

    /// Espera una etiqueta y la lee, o le escribe `mensaje`.
    fn con_etiqueta(&mut self, lector: &dyn LectorNfc, mensaje: Option<&[u8]>, es: &mut Es) -> Hecho {
        self.consola.escribir("acerque la etiqueta…\n");
        let mut esperado = 0;
        let etiqueta: Etiqueta = loop {
            self.consola.seguir()?;
            if let Some(e) = lector.buscar(500).map_err(texto_fallo)? {
                break e;
            }
            esperado += 500;
            if esperado >= PLAZO_ETIQUETA_MS {
                return Err(String::from("no apareció ninguna etiqueta"));
            }
        };
        self.linea(es, &format!("{:?}, UID {}", etiqueta.tipo, hex(&etiqueta.uid)));
        if let Some(m) = mensaje {
            nfc::etiqueta::escribir(lector, &etiqueta, m).map_err(texto_fallo)?;
            self.linea(es, &format!("escritos {} bytes", m.len()));
            return Ok(());
        }
        let contenido = nfc::etiqueta::leer(lector, &etiqueta).map_err(texto_fallo)?;
        let Some(mensaje) = contenido.mensaje else {
            self.linea(es, "la etiqueta no está preparada para NDEF");
            return Ok(());
        };
        let como = if contenido.escribible { "se puede escribir" } else { "solo lectura" };
        self.linea(es, &format!("{} de {} bytes, {}", mensaje.len(), contenido.capacidad, como));
        if mensaje.is_empty() {
            return Ok(());
        }
        for r in nfc::ndef::leer(&mensaje).map_err(texto_fallo)? {
            if let Some((idioma, texto)) = r.como_texto() {
                self.linea(es, &format!("texto ({}): {}", idioma, texto));
            } else if let Some(uri) = r.como_uri() {
                self.linea(es, &format!("uri: {}", uri));
            } else {
                self.linea(es, &format!("registro {} «{}»: {}", r.tnf, String::from_utf8_lossy(&r.tipo), hex(&r.datos)));
            }
        }
        Ok(())
    }

    // ---- fido --------------------------------------------------------------

    pub fn orden_fido(&mut self, args: &[String], es: &mut Es) -> Hecho {
        const USO: &str = "uso: fido [info | pin | credenciales | borrar <id> | huellas [registrar [nombre] | borrar <id> | nombrar <id> <nombre>] | guiño | restablecer]\n     (tras la orden puede ir el nombre de la llave: fido info fido1)";
        let c = self.perifericos()?;
        let (verbo, resto) = args.split_first().map_or(("info", args), |(v, r)| (v.as_str(), r));
        let (nombre, resto) = self.elegir(&c, Clase::Fido, resto)?;
        let llave = c.fido(&nombre).map_err(texto_fallo)?;
        let resto: Vec<&str> = resto.iter().map(String::as_str).collect();
        match (verbo, resto.as_slice()) {
            ("info", []) => self.fido_info(&llave, es),
            ("pin", []) => {
                let info = ctap2::informacion(&llave).map_err(texto_fallo)?;
                match info.opcion("clientPin") {
                    Some(true) => {
                        let actual = self.pin_de("PIN actual de la llave: ")?;
                        let nuevo = self.pin_nuevo("PIN nuevo")?;
                        pin::cambiar(&llave, &info, &actual, &nuevo).map_err(texto_fallo)
                    }
                    Some(false) => {
                        let nuevo = self.pin_nuevo("PIN nuevo")?;
                        pin::poner(&llave, &info, &nuevo).map_err(texto_fallo)
                    }
                    None => Err(String::from("esta llave no admite PIN")),
                }
            }
            ("credenciales", []) => {
                let permiso = self.permiso_fido(&llave, pin::para::GESTIONAR)?;
                let (hay, libres) = gestion::cuantas(&llave, &permiso).map_err(texto_fallo)?;
                self.linea(es, &format!("{} guardadas, sitio para {} más", hay, libres));
                if hay == 0 {
                    return Ok(());
                }
                for sitio in gestion::sitios(&llave, &permiso).map_err(texto_fallo)? {
                    self.linea(es, &sitio.rp);
                    for g in gestion::credenciales(&llave, &permiso, &sitio).map_err(texto_fallo)? {
                        self.linea(es, &format!("  {} ({})  id {}", g.usuario.nombre, g.usuario.nombre_visible, hex(&g.id)));
                    }
                }
                Ok(())
            }
            ("borrar", [id]) => {
                let inicio = id.to_ascii_lowercase();
                let permiso = self.permiso_fido(&llave, pin::para::GESTIONAR)?;
                let mut halladas = Vec::new();
                for sitio in gestion::sitios(&llave, &permiso).map_err(texto_fallo)? {
                    for g in gestion::credenciales(&llave, &permiso, &sitio).map_err(texto_fallo)? {
                        if !inicio.is_empty() && hex(&g.id).starts_with(&inicio) {
                            halladas.push((sitio.rp.clone(), g));
                        }
                    }
                }
                match halladas.as_slice() {
                    [(rp, g)] => {
                        self.consola.confirmar(&format!("Se borra de la llave la credencial de {} en {}; no se puede recuperar.", g.usuario.nombre, rp))?;
                        gestion::borrar(&llave, &permiso, &g.id).map_err(texto_fallo)
                    }
                    [] => Err(String::from("ninguna credencial tiene un id que empiece así")),
                    _ => Err(String::from("hay varias con ese comienzo: escriba más cifras del id")),
                }
            }
            ("huellas", resto) => self.fido_huellas(&llave, resto, es, USO),
            ("guiño", []) => llave.intercambiar(0x08, &[], 3_000).map(drop).map_err(texto_fallo),
            ("restablecer", []) => {
                self.consola.confirmar("La llave queda como nueva: se pierden todas sus credenciales y su PIN.")?;
                self.consola.escribir("toque la llave (muchas exigen haberla enchufado hace menos de diez segundos)…\n");
                ctap2::restablecer(&llave).map_err(texto_fallo)
            }
            _ => Err(String::from(USO)),
        }
    }

    fn permiso_fido(&mut self, llave: &dyn LlaveFido, usos: u8) -> Result<pin::Permiso, String> {
        let info = ctap2::informacion(llave).map_err(texto_fallo)?;
        if info.opcion("clientPin") == Some(true) {
            let p = self.pin_de("PIN de la llave: ")?;
            pin::permiso_con_pin(llave, &info, &p, usos, None).map_err(texto_fallo)
        } else if info.opcion("uv") == Some(true) {
            self.consola.escribir("identifíquese en la llave…\n");
            pin::permiso_con_uv(llave, &info, usos, None).map_err(texto_fallo)
        } else {
            Err(String::from("la llave no tiene PIN; póngale uno con «fido pin»"))
        }
    }

    fn fido_info(&mut self, llave: &dyn LlaveFido, es: &mut Es) -> Hecho {
        let i = llave.info();
        let (a, b, c) = i.version;
        self.linea(es, &format!("{} (CTAPHID {}, versión {}.{}.{})", i.nombre, i.protocolo, a, b, c));
        if !i.cbor {
            let v = u2f::version(llave).map_err(texto_fallo)?;
            self.linea(es, &format!("solo CTAP1/U2F: {}", v));
            return Ok(());
        }
        let info = ctap2::informacion(llave).map_err(texto_fallo)?;
        self.linea(es, &format!("versiones: {}", info.versiones.join(", ")));
        self.linea(es, &format!("AAGUID: {}", hex(&info.aaguid)));
        if !info.extensiones.is_empty() {
            self.linea(es, &format!("extensiones: {}", info.extensiones.join(", ")));
        }
        let opciones: Vec<String> = info.opciones.iter().map(|(n, v)| format!("{}={}", n, if *v { "sí" } else { "no" })).collect();
        self.linea(es, &format!("opciones: {}", opciones.join(", ")));
        if let Some(f) = info.firmware {
            self.linea(es, &format!("firmware: {}", f));
        }
        if let Some(n) = info.pin_minimo {
            self.linea(es, &format!("PIN de {} caracteres o más", n));
        }
        if let Some(n) = info.credenciales_libres {
            self.linea(es, &format!("sitio para {} credenciales más", n));
        }
        if info.debe_cambiar_pin {
            self.linea(es, "la llave exige cambiar el PIN antes de usarla");
        }
        if info.opcion("clientPin") == Some(true) {
            let (quedan, hay_que_sacarla) = pin::intentos(llave, &info).map_err(texto_fallo)?;
            let nota = if hay_que_sacarla { " (desenchúfela antes de probar otra vez)" } else { "" };
            self.linea(es, &format!("intentos de PIN: {}{}", quedan, nota));
        }
        Ok(())
    }

    fn fido_huellas(&mut self, llave: &dyn LlaveFido, args: &[&str], es: &mut Es, uso: &str) -> Hecho {
        match args {
            [] => {
                let permiso = self.permiso_fido(llave, pin::para::HUELLAS)?;
                let lista = huellas::listar(llave, &permiso).map_err(texto_fallo)?;
                if lista.is_empty() {
                    self.linea(es, "ninguna huella apuntada");
                }
                for h in lista {
                    self.linea(es, &format!("{}  {}", hex(&h.id), h.nombre));
                }
                Ok(())
            }
            ["registrar", nombre @ ..] => {
                let permiso = self.permiso_fido(llave, pin::para::HUELLAS)?;
                let sensor = huellas::sensor(llave).map_err(texto_fallo)?;
                let gesto = if sensor.deslizar { "deslice" } else { "apoye" };
                self.consola.escribir(&format!("{} el dedo en la llave…\n", gesto));
                let mut a = huellas::empezar(llave, &permiso).map_err(texto_fallo)?;
                let mut muestras = 1;
                while a.faltan > 0 {
                    if self.consola.seguir().is_err() || muestras >= huellas::MUESTRAS_MAXIMAS {
                        huellas::cancelar(llave).map_err(texto_fallo)?;
                        return Err(if muestras >= huellas::MUESTRAS_MAXIMAS {
                            String::from("demasiadas muestras malas")
                        } else {
                            String::from(CORTADO)
                        });
                    }
                    self.consola.escribir(&format!("{}; faltan {}. Otra vez…\n", huellas::nombre_muestra(a.estado), a.faltan));
                    a = huellas::seguir(llave, &permiso, &a.id).map_err(texto_fallo)?;
                    muestras += 1;
                }
                if !nombre.is_empty() {
                    huellas::renombrar(llave, &permiso, &a.id, &nombre.join(" ")).map_err(texto_fallo)?;
                }
                self.linea(es, &format!("huella apuntada: {}", hex(&a.id)));
                Ok(())
            }
            ["borrar", id] => {
                let id = de_hex(id)?;
                let permiso = self.permiso_fido(llave, pin::para::HUELLAS)?;
                self.consola.confirmar("Se borra esa huella de la llave.")?;
                huellas::borrar(llave, &permiso, &id).map_err(texto_fallo)
            }
            ["nombrar", id, nombre @ ..] if !nombre.is_empty() => {
                let id = de_hex(id)?;
                let permiso = self.permiso_fido(llave, pin::para::HUELLAS)?;
                huellas::renombrar(llave, &permiso, &id, &nombre.join(" ")).map_err(texto_fallo)
            }
            _ => Err(String::from(uso)),
        }
    }
}
