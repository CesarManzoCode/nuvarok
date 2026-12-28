//! Las órdenes de archivos y el reparto de todas.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use archivos::protocolo::{MAX_DATOS, abrir};
use comun::archivos::{Atributos, Cambios, ErrorArchivos, Permisos, TipoNodo};
use interprete::analisis::Letra;
use interprete::{permisos, rutas};

use crate::ayuda;
use crate::consola::CORTADO;
use crate::shell::{Es, Hecho, Shell};

/// Las opciones (`-rl`) y lo demás. `--` acaba las opciones.
fn opciones<'a>(args: &'a [String], validas: &str) -> Result<(Vec<char>, Vec<&'a str>), String> {
    let (mut op, mut resto, mut fin) = (Vec::new(), Vec::new(), false);
    for a in args {
        match a.strip_prefix('-') {
            _ if fin => resto.push(a.as_str()),
            Some("-") => fin = true,
            Some(o) if !o.is_empty() => {
                for c in o.chars() {
                    if !validas.contains(c) {
                        return Err(format!("no conozco la opción -{}", c));
                    }
                    op.push(c);
                }
            }
            _ => resto.push(a.as_str()),
        }
    }
    Ok((op, resto))
}

fn en(ruta: &str, e: impl core::fmt::Display) -> String {
    format!("{}: {}", ruta, e)
}

fn es_directorio(fs: &Archivos, ruta: &str) -> bool {
    fs.atributos(ruta).is_ok_and(|a| a.tipo == TipoNodo::Directorio)
}

fn letra_de(t: TipoNodo) -> char {
    match t {
        TipoNodo::Directorio => 'd',
        TipoNodo::EnlaceSimbolico => 'l',
        TipoNodo::Archivo => '-',
        TipoNodo::AparatoBloques => 'b',
        TipoNodo::AparatoCaracteres => 'c',
        _ => '?',
    }
}

impl Shell {
    pub fn despachar(&mut self, a: &[String], es: &mut Es) -> Hecho {
        let args = &a[1..];
        let Some(ficha) = ayuda::ficha(&a[0]) else { return self.desconocida(a, es) };
        // `grep` y `find` son atajos de las dos formas de buscar.
        match (ficha.nombre, a[0].as_str()) {
            ("buscar", "grep") => {
                let mut v = vec![String::from("texto")];
                v.extend_from_slice(args);
                return self.buscar(&v, es);
            }
            ("buscar", "find") => return self.buscar_como_find(args, es),
            _ => {}
        }
        match ficha.nombre {
            "listar" => self.listar(args, es),
            "ver" => self.ver(args, es),
            "ir" => self.ir(args),
            "donde" => {
                let d = self.dir.clone();
                self.linea(es, &d);
                Ok(())
            }
            "copiar" => self.copiar(args, es),
            "mover" => self.mover(args, es),
            "borrar" => self.borrar(args, es),
            "crear" => self.crear(args, es),
            "enlazar" => self.enlazar(args),
            "permisos" => self.permisos(args, es),
            "dueño" => self.dueno(args, es),
            "buscar" => self.buscar(args, es),
            "escribir" => {
                let (salto, resto) = match args.split_first() {
                    Some((p, r)) if p == "-n" => (false, r),
                    _ => (true, args),
                };
                self.di(es, &resto.join(" "));
                if salto {
                    self.di(es, "\n");
                }
                Ok(())
            }
            "contar" => self.contar(args, es),
            "editar" => match args {
                [ruta] => {
                    let ruta = self.ruta(ruta);
                    self.editar(&ruta).map(drop)
                }
                _ => Err(String::from("uso: editar archivo")),
            },
            "espacio" => self.espacio(es),
            "ayuda" => self.ayuda(args, es),
            "configuracion" => self.ordenes_configuracion(args, es),
            "teclado" => self.orden_teclado(args, es),
            "bluetooth" => self.orden_bluetooth(args, es),
            "super-sudo" => self.super_sudo(args, es),
            "sudo" => self.sudo(args, es),
            "linux" => self.orden_linux(args, es),
            "huella" => self.orden_huella(args, es),
            "wifi" => self.orden_wifi(args, es),
            "modem" => self.orden_modem(args, es),
            "iphone" => self.orden_iphone(args, es),
            "camara" => self.orden_camara(args, es),
            "tv" => self.orden_tv(args, es),
            "entrada" => self.orden_entrada(args, es),
            "periferico" => self.orden_periferico(args, es),
            "serie" => self.orden_serie(args, es),
            "tarjeta" => self.orden_tarjeta(args, es),
            "nfc" => self.orden_nfc(args, es),
            "fido" => self.orden_fido(args, es),
            "impresora" => self.orden_impresora(args, es),
            "imprimir" => self.orden_imprimir(args, es),
            "escanear" => self.orden_escanear(args, es),
            "distribuciones" => self.orden_distribuciones(args, es),
            "yo" | "contraseña" | "usuarios" | "grupos" | "derechos" => self.personas(ficha.nombre, args, es),
            "discos" | "particiones" | "formatear" | "montar" | "desmontar" => self.discos(ficha.nombre, args, es),
            "raid" => self.orden_raid(args, es),
            "unidades" | "expulsar" | "optica" | "grabar" | "cinta" | "cambiador" => self.orden_unidades(ficha.nombre, args, es),
            otra => self.equipo(otra, args, es),
        }
    }

    fn ayuda(&mut self, args: &[String], es: &mut Es) -> Hecho {
        if let Some(nombre) = args.first() {
            let f = ayuda::ficha(nombre).ok_or_else(|| format!("«{}» no es una orden del intérprete", nombre))?;
            let nombre = self.color(es, "96", f.nombre);
            self.linea(es, &format!("{}: {}", nombre, f.que));
            self.linea(es, &format!("uso: {}", f.uso));
            if !f.otros.is_empty() {
                self.linea(es, &format!("también: {}", f.otros.join(", ")));
            }
            self.linea(es, "ejemplos:");
            for e in f.ejemplos {
                self.linea(es, &format!("  {}", e));
            }
            return Ok(());
        }
        let mut grupo = "";
        let mut texto = String::new();
        for f in ayuda::ORDENES {
            if f.grupo != grupo {
                grupo = f.grupo;
                texto.push_str(&format!("{}\n", self.color(es, "96", grupo)));
            }
            texto.push_str(&format!("  {:<14}{}\n", f.nombre, f.que));
        }
        texto.push_str("«ayuda <orden>» da su uso y ejemplos. Se unen con ; && | y se redirige con > >> <.\n");
        texto.push_str("Lo que no es una orden se lanza como programa.\n");
        self.di(es, &texto);
        Ok(())
    }

    fn ir(&mut self, args: &[String]) -> Hecho {
        let destino = match args {
            [] => self.casa.clone(),
            [a] if a == "-" => self.anterior.clone().ok_or("no hay directorio anterior")?,
            [a] => self.ruta(a),
            _ => return Err(String::from("uso: ir [ruta]")),
        };
        let at = self.fs().atributos(&destino).map_err(|e| en(&destino, e))?;
        if at.tipo != TipoNodo::Directorio {
            return Err(en(&destino, "no es un directorio"));
        }
        self.anterior = Some(core::mem::replace(&mut self.dir, destino));
        Ok(())
    }

    fn renglon_largo(&self, fs: &Archivos, ruta: &str, nombre: &str, a: &Atributos, nombres: &Nombres) -> String {
        let t = a.modificacion.segundos;
        let f = nv_fecha(t.saturating_add(self.desfase()));
        let mut s = format!(
            "{}{} {:>3} {:<10} {:<10} {:>11} {} {}",
            letra_de(a.tipo),
            permisos::texto(a.permisos.bits()),
            a.enlaces,
            nombres.persona(a.dueno),
            nombres.grupo(a.grupo),
            a.tamano,
            f,
            nombre
        );
        if a.tipo == TipoNodo::EnlaceSimbolico
            && let Ok(d) = fs.leer_enlace(ruta)
        {
            s.push_str(&format!(" -> {}", String::from_utf8_lossy(&d)));
        }
        s
    }

    fn listar(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let (op, mut rutas_pedidas) = opciones(args, "la1")?;
        let (largo, todo) = (op.contains(&'l'), op.contains(&'a'));
        if rutas_pedidas.is_empty() {
            rutas_pedidas.push(".");
        }
        let fs = self.fs();
        let nombres = if largo { Nombres::de(self) } else { Nombres::default() };
        let varias = rutas_pedidas.len() > 1;
        for pedida in rutas_pedidas {
            self.consola.seguir()?;
            let ruta = self.ruta(pedida);
            let at = match fs.atributos(&ruta) {
                Ok(a) => a,
                Err(e) => {
                    self.error(es, &en(pedida, e));
                    continue;
                }
            };
            if at.tipo != TipoNodo::Directorio {
                let s = if largo {
                    let a = fs.atributos_sin_seguir(&ruta).unwrap_or(at);
                    self.renglon_largo(&fs, &ruta, pedida, &a, &nombres)
                } else {
                    String::from(pedida)
                };
                self.linea(es, &s);
                continue;
            }
            let mut entradas = match fs.directorio(&ruta) {
                Ok(v) => v,
                Err(e) => {
                    self.error(es, &en(pedida, e));
                    continue;
                }
            };
            entradas.sort_by(|a, b| a.nombre.cmp(&b.nombre));
            entradas.retain(|e| todo || !e.nombre.starts_with(b"."));
            if varias {
                self.linea(es, &format!("{}:", pedida));
            }
            let pintado = |sh: &Shell, es: &Es, t: TipoNodo, n: &str| match t {
                TipoNodo::Directorio => sh.color(es, "34", n),
                TipoNodo::EnlaceSimbolico => sh.color(es, "36", n),
                _ => String::from(n),
            };
            if largo {
                for e in &entradas {
                    self.consola.seguir()?;
                    let nombre = e.nombre_texto();
                    let hijo = rutas::unir(&ruta, &nombre);
                    let s = match fs.atributos_sin_seguir(&hijo) {
                        Ok(a) => {
                            let n = pintado(self, es, a.tipo, &nombre);
                            self.renglon_largo(&fs, &hijo, &n, &a, &nombres)
                        }
                        Err(err) => {
                            self.error(es, &en(&hijo, err));
                            continue;
                        }
                    };
                    self.linea(es, &s);
                }
            } else if es.salida.is_some() {
                for e in &entradas {
                    self.linea(es, &e.nombre_texto());
                }
            } else {
                // Las columnas se calculan sin colores y se pintan después.
                let planos: Vec<String> = entradas.iter().map(|e| e.nombre_texto()).collect();
                let mayor = planos.iter().map(|n| n.chars().count()).max().unwrap_or(0) + 2;
                if !planos.is_empty() {
                    let por_fila = (self.consola.tamano().0 / mayor).max(1);
                    let mut s = String::new();
                    for (i, (e, n)) in entradas.iter().zip(&planos).enumerate() {
                        s.push_str(&pintado(self, es, e.tipo, n));
                        if (i + 1) % por_fila == 0 || i + 1 == planos.len() {
                            s.push('\n');
                        } else {
                            (n.chars().count()..mayor).for_each(|_| s.push(' '));
                        }
                    }
                    self.di(es, &s);
                }
            }
        }
        Ok(())
    }

    /// Pasa a `que` el contenido de cada archivo pedido (o la entrada), por trozos.
    fn por_trozos(&mut self, args: &[&str], es: &mut Es, que: &mut dyn FnMut(&mut Shell, &mut Es, &str, &[u8])) -> Hecho {
        if args.is_empty() {
            let datos = es.entrada.take().ok_or("diga qué archivo, o páselo con «|» o «<»")?;
            que(self, es, "", &datos);
            return Ok(());
        }
        let fs = self.fs();
        // Lo más que da una petición.
        let mut trozo = vec![0u8; MAX_DATOS];
        for pedida in args {
            let ruta = self.ruta(pedida);
            let a = match fs.abrir_lectura(&ruta) {
                Ok(a) => a,
                Err(e) => {
                    self.error(es, &en(pedida, e));
                    continue;
                }
            };
            loop {
                self.consola.seguir()?;
                match a.leer(&mut trozo) {
                    Ok(0) => break,
                    Ok(n) => que(self, es, pedida, &trozo[..n]),
                    Err(e) => {
                        self.error(es, &en(pedida, e));
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    fn ver(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let (_, rutas_pedidas) = opciones(args, "")?;
        // Un carácter puede quedar partido entre dos trozos.
        let mut resto: Vec<u8> = Vec::new();
        self.por_trozos(&rutas_pedidas, es, &mut |sh, es, _, datos| match &mut es.salida {
            Some(s) => s.extend_from_slice(datos),
            None => {
                resto.extend_from_slice(datos);
                let corte = match core::str::from_utf8(&resto) {
                    Err(e) if e.error_len().is_none() => e.valid_up_to(),
                    _ => resto.len(),
                };
                // Los demás controles (incluido `ESC`) no llegan a la pantalla.
                let texto: String = String::from_utf8_lossy(&resto[..corte])
                    .chars()
                    .map(|c| if c.is_control() && !matches!(c, '\n' | '\t') { '·' } else { c })
                    .collect();
                sh.consola.escribir(&texto);
                resto.drain(..corte);
            }
        })
    }

    fn contar(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let (_, rutas_pedidas) = opciones(args, "")?;
        let mut cuentas: Vec<(String, u64, u64, u64, bool)> = Vec::new();
        self.por_trozos(&rutas_pedidas, es, &mut |_, _, nombre, datos| {
            if cuentas.last().is_none_or(|c| c.0 != nombre) {
                cuentas.push((String::from(nombre), 0, 0, 0, false));
            }
            let Some(c) = cuentas.last_mut() else { return };
            c.3 += datos.len() as u64;
            for &b in datos {
                c.1 += u64::from(b == b'\n');
                let en_palabra = !b.is_ascii_whitespace();
                c.2 += u64::from(en_palabra && !c.4);
                c.4 = en_palabra;
            }
        })?;
        for (nombre, lineas, palabras, bytes, _) in cuentas {
            self.linea(es, &format!("{:>8} líneas {:>8} palabras {:>10} bytes {}", lineas, palabras, bytes, nombre));
        }
        Ok(())
    }

    /// Copia un nodo; los directorios, con todo lo suyo si `dentro`.
    fn copiar_nodo(&mut self, es: &mut Es, de: &str, a: &str, dentro: bool) -> Hecho {
        self.consola.seguir()?;
        let fs = self.fs();
        let at = if dentro { fs.atributos_sin_seguir(de) } else { fs.atributos(de) }.map_err(|e| en(de, e))?;
        match at.tipo {
            TipoNodo::Directorio => {
                if !dentro {
                    return Err(en(de, "es un directorio; para copiarlo con todo lo suyo, -r"));
                }
                if a == de || a.strip_prefix(de).is_some_and(|r| r.starts_with('/')) {
                    return Err(format!("no se puede copiar «{}» dentro de sí mismo", de));
                }
                // Con permiso de escribir mientras se llena; los suyos al final.
                match fs.crear_directorio(a, 0o700) {
                    Ok(()) => {}
                    Err(e) if e.archivos() == Some(ErrorArchivos::YaExiste) && es_directorio(&fs, a) => {}
                    Err(e) => return Err(en(a, e)),
                }
                for h in fs.directorio(de).map_err(|e| en(de, e))? {
                    let n = h.nombre_texto();
                    if let Err(e) = self.copiar_nodo(es, &rutas::unir(de, &n), &rutas::unir(a, &n), true) {
                        if e == CORTADO {
                            return Err(e);
                        }
                        self.error(es, &e);
                    }
                }
                let cambios = Cambios { permisos: Some(at.permisos), ..Cambios::NINGUNO };
                fs.cambiar(a, &cambios, false).map(drop).map_err(|e| en(a, e))
            }
            TipoNodo::EnlaceSimbolico => {
                let destino = fs.leer_enlace(de).map_err(|e| en(de, e))?;
                fs.crear_simbolico(a, &String::from_utf8_lossy(&destino)).map_err(|e| en(a, e))
            }
            TipoNodo::Archivo => {
                // Abrir el destino lo vacía: si es el origen, se perdería. Dos
                // nombres de un nodo dan atributos idénticos.
                if a == de || fs.atributos(a).is_ok_and(|b| b == at) {
                    return Err(format!("«{}» y «{}» son el mismo archivo", de, a));
                }
                let origen = fs.abrir_lectura(de).map_err(|e| en(de, e))?;
                let destino = fs
                    .abrir(a, abrir::ESCRIBIR | abrir::CREAR | abrir::TRUNCAR, u32::from(at.permisos.bits()))
                    .map_err(|e| en(a, e))?;
                let mut trozo = vec![0u8; 32 * 1024];
                loop {
                    self.consola.seguir()?;
                    let n = origen.leer(&mut trozo).map_err(|e| en(de, e))?;
                    if n == 0 {
                        return Ok(());
                    }
                    let mut resto = &trozo[..n];
                    while !resto.is_empty() {
                        let hecho = destino.escribir(resto).map_err(|e| en(a, e))?;
                        if hecho == 0 {
                            return Err(en(a, "no admite más datos"));
                        }
                        resto = &resto[hecho..];
                    }
                }
            }
            _ => Err(en(de, "es un aparato o una tubería y no se copia")),
        }
    }

    /// Los pares origen y destino de `copiar` y `mover`.
    fn pares(&self, rutas_pedidas: &[&str]) -> Result<Vec<(String, String)>, String> {
        let Some((destino, origenes)) = rutas_pedidas.split_last().filter(|(_, o)| !o.is_empty()) else {
            return Err(String::from("hacen falta el origen y el destino"));
        };
        let destino = self.ruta(destino);
        let dentro = es_directorio(&self.fs(), &destino);
        if !dentro && origenes.len() > 1 {
            return Err(en(&destino, "con varios orígenes el destino tiene que ser un directorio"));
        }
        Ok(origenes
            .iter()
            .map(|o| {
                let o = self.ruta(o);
                let a = if dentro { rutas::unir(&destino, rutas::nombre(&o)) } else { destino.clone() };
                (o, a)
            })
            .collect())
    }

    fn copiar(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let (op, rutas_pedidas) = opciones(args, "r")?;
        for (de, a) in self.pares(&rutas_pedidas)? {
            if let Err(e) = self.copiar_nodo(es, &de, &a, op.contains(&'r')) {
                if e == CORTADO {
                    return Err(e);
                }
                self.error(es, &e);
            }
        }
        Ok(())
    }

    fn mover(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let (_, rutas_pedidas) = opciones(args, "")?;
        let fs = self.fs();
        for (de, a) in self.pares(&rutas_pedidas)? {
            match fs.renombrar(&de, &a) {
                Ok(()) => {}
                // De un volumen a otro: copiar entero y solo entonces borrar.
                Err(e) if e.archivos() == Some(ErrorArchivos::CruceDeVolumenes) => {
                    let antes = es.fallo;
                    es.fallo = false;
                    self.copiar_nodo(es, &de, &a, true)?;
                    if es.fallo {
                        self.error(es, &en(&de, "no se copió todo: el original queda donde estaba"));
                    } else {
                        self.borrar_nodo(es, &de, true)?;
                    }
                    es.fallo |= antes;
                }
                Err(e) => self.error(es, &format!("{} → {}: {}", de, a, e)),
            }
        }
        Ok(())
    }

    fn borrar_nodo(&mut self, es: &mut Es, ruta: &str, dentro: bool) -> Hecho {
        self.consola.seguir()?;
        let fs = self.fs();
        let at = fs.atributos_sin_seguir(ruta).map_err(|e| en(ruta, e))?;
        if at.tipo != TipoNodo::Directorio {
            return fs.borrar(ruta).map_err(|e| en(ruta, e));
        }
        if !dentro {
            return Err(en(ruta, "es un directorio; para borrarlo con todo lo suyo, -r"));
        }
        for h in fs.directorio(ruta).map_err(|e| en(ruta, e))? {
            if let Err(e) = self.borrar_nodo(es, &rutas::unir(ruta, &h.nombre_texto()), true) {
                if e == CORTADO {
                    return Err(e);
                }
                self.error(es, &e);
            }
        }
        fs.quitar_directorio(ruta).map_err(|e| en(ruta, e))
    }

    fn borrar(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let (op, rutas_pedidas) = opciones(args, "rf")?;
        if rutas_pedidas.is_empty() && !op.contains(&'f') {
            return Err(String::from("diga qué borrar"));
        }
        for pedida in rutas_pedidas {
            let ruta = self.ruta(pedida);
            if op.contains(&'f') && self.fs().atributos_sin_seguir(&ruta).is_err_and(|e| e.archivos() == Some(ErrorArchivos::NoExiste)) {
                continue;
            }
            if let Err(e) = self.borrar_nodo(es, &ruta, op.contains(&'r')) {
                if e == CORTADO {
                    return Err(e);
                }
                self.error(es, &e);
            }
        }
        Ok(())
    }

    fn crear(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let (op, rutas_pedidas) = opciones(args, "p")?;
        if rutas_pedidas.is_empty() {
            return Err(String::from("diga qué directorio crear"));
        }
        let fs = self.fs();
        for pedida in rutas_pedidas {
            let ruta = self.ruta(pedida);
            if !op.contains(&'p') {
                if let Err(e) = fs.crear_directorio(&ruta, 0o755) {
                    self.error(es, &en(pedida, e));
                }
                continue;
            }
            let mut hecho = String::new();
            for tramo in ruta.split('/').filter(|t| !t.is_empty()) {
                hecho.push('/');
                hecho.push_str(tramo);
                if es_directorio(&fs, &hecho) {
                    continue;
                }
                if let Err(e) = fs.crear_directorio(&hecho, 0o755) {
                    self.error(es, &en(&hecho, e));
                    break;
                }
            }
        }
        Ok(())
    }

    fn enlazar(&mut self, args: &[String]) -> Hecho {
        let (op, r) = opciones(args, "s")?;
        let [destino, nombre] = r[..] else { return Err(String::from("uso: enlazar [-s] destino nombre")) };
        let nuevo = self.ruta(nombre);
        if op.contains(&'s') {
            // El destino de un simbólico se guarda como se escribió.
            self.fs().crear_simbolico(&nuevo, destino).map_err(|e| en(nombre, e))
        } else {
            let existente = self.ruta(destino);
            self.fs().enlazar(&existente, &nuevo).map_err(|e| en(nombre, e))
        }
    }

    fn permisos(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let fs = self.fs();
        let (modo, rutas_pedidas) = match args {
            [] => return Err(String::from("uso: permisos [modo] ruta…")),
            // Si lo primero no es un modo, son rutas que mostrar.
            [m, resto @ ..] if permisos::aplicar(m, 0, false).is_ok() && !resto.is_empty() => (Some(m), resto),
            todas => (None, todas),
        };
        for pedida in rutas_pedidas {
            let ruta = self.ruta(pedida);
            let at = match fs.atributos(&ruta) {
                Ok(a) => a,
                Err(e) => {
                    self.error(es, &en(pedida, e));
                    continue;
                }
            };
            match modo {
                Some(m) => {
                    let nuevos = permisos::aplicar(m, at.permisos.bits(), at.tipo == TipoNodo::Directorio)?;
                    let cambios = Cambios { permisos: Some(Permisos::desde_bits(nuevos)), ..Cambios::NINGUNO };
                    if let Err(e) = fs.cambiar(&ruta, &cambios, false) {
                        self.error(es, &en(pedida, e));
                    }
                }
                None => {
                    let s = format!("{} {:o} {}", permisos::texto(at.permisos.bits()), at.permisos.bits(), pedida);
                    self.linea(es, &s);
                }
            }
        }
        Ok(())
    }

    fn dueno(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let [quien, rutas_pedidas @ ..] = args else { return Err(String::from("uso: dueño persona[:grupo] ruta…")) };
        if rutas_pedidas.is_empty() {
            return Err(String::from("uso: dueño persona[:grupo] ruta…"));
        }
        let (persona, grupo) = quien.split_once(':').unwrap_or((quien, ""));
        let cuentas = self.cuentas();
        let dueno = match persona {
            "" => None,
            p => Some(match p.parse() {
                Ok(n) => n,
                Err(_) => cuentas.info_usuario(p).map_err(|e| en(p, e))?.uid,
            }),
        };
        let grupo = match grupo {
            "" => None,
            g => Some(match g.parse() {
                Ok(n) => n,
                Err(_) => cuentas.info_grupo(g).map_err(|e| en(g, e))?.gid,
            }),
        };
        let cambios = Cambios { dueno, grupo, ..Cambios::NINGUNO };
        for pedida in rutas_pedidas {
            let ruta = self.ruta(pedida);
            if let Err(e) = self.fs().cambiar(&ruta, &cambios, false) {
                self.error(es, &en(pedida, e));
            }
        }
        Ok(())
    }

    fn buscar(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let [modo, resto @ ..] = args else { return Err(String::from("uso: buscar texto|nombre <patrón> [ruta…]")) };
        match modo.as_str() {
            "texto" => {
                let (op, r) = opciones(resto, "irn")?;
                let [patron, rutas_pedidas @ ..] = &r[..] else { return Err(String::from("uso: buscar texto [-i] <patrón> [ruta…]")) };
                let sin_mayus = op.contains(&'i');
                let patron = if sin_mayus { patron.to_lowercase() } else { String::from(*patron) };
                if rutas_pedidas.is_empty() {
                    if let Some(datos) = es.entrada.take() {
                        self.buscar_en(es, "", &datos, &patron, sin_mayus)?;
                    } else {
                        let d = self.dir.clone();
                        self.recorrer_texto(es, &d, &patron, sin_mayus)?;
                    }
                }
                for pedida in rutas_pedidas {
                    let ruta = self.ruta(pedida);
                    self.recorrer_texto(es, &ruta, &patron, sin_mayus)?;
                }
                Ok(())
            }
            "nombre" => {
                let (patron, donde) = match resto {
                    [p] => (p, "."),
                    [p, d] => (p, d.as_str()),
                    _ => return Err(String::from("uso: buscar nombre <patrón> [directorio]")),
                };
                // Sin comodines basta con que el nombre lo contenga.
                let con = if patron.contains(['*', '?']) { patron.clone() } else { format!("*{}*", patron) };
                let letras: Vec<Letra> = con.chars().map(|c| Letra { c, comodin: matches!(c, '*' | '?') }).collect();
                let ruta = self.ruta(donde);
                self.recorrer_nombres(es, &ruta, &letras)
            }
            _ => Err(String::from("se busca «texto» o «nombre»")),
        }
    }

    /// `find [directorio] [-name patrón]`.
    fn buscar_como_find(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let (donde, patron) = match args {
            [] => (".", "*"),
            [n, p] if n == "-name" => (".", p.as_str()),
            [d] => (d.as_str(), "*"),
            [d, n, p] if n == "-name" => (d.as_str(), p.as_str()),
            _ => return Err(String::from("uso: find [directorio] [-name patrón]")),
        };
        self.buscar(&[String::from("nombre"), String::from(patron), String::from(donde)], es)
    }

    fn recorrer_nombres(&mut self, es: &mut Es, dir: &str, patron: &[Letra]) -> Hecho {
        self.consola.seguir()?;
        let mut entradas = match self.fs().directorio(dir) {
            Ok(v) => v,
            Err(e) => {
                self.error(es, &en(dir, e));
                return Ok(());
            }
        };
        entradas.sort_by(|a, b| a.nombre.cmp(&b.nombre));
        for e in entradas {
            let n = e.nombre_texto();
            let hijo = rutas::unir(dir, &n);
            if rutas::coincide(patron, &n) {
                self.linea(es, &hijo);
            }
            if e.tipo == TipoNodo::Directorio {
                self.recorrer_nombres(es, &hijo, patron)?;
            }
        }
        Ok(())
    }

    fn recorrer_texto(&mut self, es: &mut Es, ruta: &str, patron: &str, sin_mayus: bool) -> Hecho {
        self.consola.seguir()?;
        let fs = self.fs();
        match fs.atributos(ruta) {
            Ok(a) if a.tipo == TipoNodo::Directorio => {
                match fs.directorio(ruta) {
                    Ok(v) => {
                        for h in v {
                            // Los enlaces dentro del árbol no se siguen: darían vueltas.
                            if h.tipo != TipoNodo::EnlaceSimbolico {
                                self.recorrer_texto(es, &rutas::unir(ruta, &h.nombre_texto()), patron, sin_mayus)?;
                            }
                        }
                    }
                    Err(e) => self.error(es, &en(ruta, e)),
                }
                Ok(())
            }
            Ok(a) if a.tipo == TipoNodo::Archivo => match fs.leer_todo(ruta) {
                Ok(datos) => self.buscar_en(es, ruta, &datos, patron, sin_mayus),
                Err(e) => {
                    self.error(es, &en(ruta, e));
                    Ok(())
                }
            },
            Ok(_) => Ok(()),
            Err(e) => {
                self.error(es, &en(ruta, e));
                Ok(())
            }
        }
    }

    fn buscar_en(&mut self, es: &mut Es, nombre: &str, datos: &[u8], patron: &str, sin_mayus: bool) -> Hecho {
        let binario = datos.contains(&0);
        for (i, linea) in String::from_utf8_lossy(datos).lines().enumerate() {
            if i % 1024 == 0 {
                self.consola.seguir()?;
            }
            let hay = if sin_mayus { linea.to_lowercase().contains(patron) } else { linea.contains(patron) };
            if !hay {
                continue;
            }
            if binario {
                self.linea(es, &format!("{}: coincide (no es texto)", nombre));
                break;
            }
            let limpia: String = linea.chars().map(|c| if c.is_control() && c != '\t' { '·' } else { c }).collect();
            if nombre.is_empty() {
                self.linea(es, &limpia);
            } else {
                let donde = self.color(es, "35", nombre);
                self.linea(es, &format!("{}:{}: {}", donde, i + 1, limpia));
            }
        }
        Ok(())
    }

    fn espacio(&mut self, es: &mut Es) -> Hecho {
        let fs = self.fs();
        let montajes = fs.montajes().map_err(|e| e.to_string())?;
        self.linea(es, &format!("{:<20} {:<8} {:>12} {:>12}", "punto", "formato", "total", "libre"));
        for m in montajes {
            match fs.info_volumen(&m.punto) {
                Ok(v) => {
                    let b = u64::from(v.tamano_bloque);
                    let s = format!(
                        "{:<20} {:<8} {:>12} {:>12}",
                        m.punto,
                        v.formato,
                        tamano(v.bloques_totales * b),
                        tamano(v.bloques_disponibles * b)
                    );
                    self.linea(es, &s);
                }
                Err(e) => self.error(es, &en(&m.punto, e)),
            }
        }
        Ok(())
    }
}

pub fn tamano(bytes: u64) -> String {
    let mut v = bytes;
    let mut resto = 0;
    let mut i = 0;
    while v >= 1024 && i < 4 {
        resto = v % 1024 * 10 / 1024;
        v /= 1024;
        i += 1;
    }
    if i == 0 { format!("{} B", v) } else { format!("{}.{} {}iB", v, resto, ["K", "M", "G", "T"][i - 1]) }
}

pub fn nv_fecha(segundos: i64) -> String {
    let f = biblioteca::tiempo::FechaHora::desde_ns(segundos.saturating_mul(1_000_000_000));
    format!("{:04}-{:02}-{:02} {:02}:{:02}", f.anio, f.mes, f.dia, f.hora, f.minuto)
}

/// Nombres de personas y grupos para `listar -l`; lo que no se sabe, su número.
#[derive(Default)]
struct Nombres {
    personas: Vec<(u32, String)>,
    grupos: Vec<(u32, String)>,
}

impl Nombres {
    fn de(sh: &Shell) -> Nombres {
        let c = sh.cuentas();
        Nombres {
            personas: c.listar_usuarios().map(|v| v.into_iter().map(|u| (u.uid, u.nombre)).collect()).unwrap_or_default(),
            grupos: c.listar_grupos().map(|v| v.into_iter().map(|g| (g.gid, g.nombre)).collect()).unwrap_or_default(),
        }
    }

    fn en(lista: &[(u32, String)], n: u32) -> String {
        lista.iter().find(|x| x.0 == n).map_or_else(|| n.to_string(), |x| x.1.clone())
    }

    fn persona(&self, n: u32) -> String {
        Nombres::en(&self.personas, n)
    }

    fn grupo(&self, n: u32) -> String {
        Nombres::en(&self.grupos, n)
    }
}
