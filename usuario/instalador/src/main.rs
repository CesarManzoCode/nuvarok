//! `instalador.elf`: una pregunta, «nada» o «lo básico» (D-025).
//! Declaración: `docs/declaraciones/instalador.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod arranque;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;
use disco::InfoParticion;
use disco::gpt::{self, TablaGpt};
use entorno::ancla::{Ancla, Disco, proteccion};
use entorno::distribuciones::{Avance, Distribuciones, renglon_de_paso};
use entorno::linux::Linux;
use entorno::sistema::{ACTUALIZAR, Basico, PUNTO_DISCO, TIPO_SISTEMA};
use entorno::terminal::Entrada;
use entorno::{Sesion, Terminal, sesion};
use instalador::{NOMBRE_ARRANQUE, NOMBRE_PARTICION, PLAN, Paso, tamano_arranque};
use usuarios::modelo::{MAX_CONTRASENA, NOMBRE_SERVICIO, Politica, nombre_valido};

nv::programa!(principal);

/// ctrl+C en una pregunta: vuelve a la primera.
const CORTADO: &str = "";

fn principal(mut inicio: nv::Inicio) -> i64 {
    if let Err(t) = teclado::cargar(inicio.programas_con_indice()) {
        nv::eprintln!("{}", t);
    }
    let sesion = match Sesion::tomar(&mut inicio) {
        Ok(s) => s,
        Err(cual) => return entorno::sesion::falta("instalador", cual),
    };
    let Some(terminal) = sesion.terminal.as_ref() else {
        nv::eprintln!("instalador: hace falta una terminal para preguntar");
        return 2;
    };
    // El primer mensaje de la terminal es su tamaño.
    let _ = terminal.leer(nv::tiempo::plazo_en(nv::tiempo::Duracion::desde_ms(200)));
    let mut i = Instalador {
        s: &sesion,
        t: terminal,
        creada: None,
        arranque: None,
        paquete: None,
        personalidad: entorno::linux::PERSONALIDAD,
        distribucion: None,
        teclado: None,
    };
    match sesion.argumentos.split_first() {
        Some((orden, resto)) if orden == ACTUALIZAR => i.actualizar(resto),
        _ => i.preguntar(),
    }
}

struct Instalador<'a> {
    s: &'a Sesion,
    t: &'a Terminal,
    /// GUID único de la partición que creó esta corrida.
    creada: Option<[u8; 16]>,
    /// La partición de arranque del disco, y si la creó esta corrida.
    arranque: Option<(InfoParticion, bool)>,
    /// Lo que se pone en ella.
    paquete: Option<arranque::Paquete>,
    personalidad: &'static str,
    /// La distribución de Linux que se descargará al terminar.
    distribucion: Option<String>,
    /// La distribución de teclado elegida; `None`: la que ya estaba.
    teclado: Option<String>,
}

/// Las que se ofrecen a la vista; las demás se escriben por su nombre.
const TECLADOS: [(&str, &str); 8] = [
    ("latinoamericano", "Español latinoamericano"),
    ("espanol", "Español de España"),
    ("ingles", "Inglés de EE. UU."),
    ("us(intl)", "Inglés de EE. UU. internacional, con teclas muertas"),
    ("br", "Portugués de Brasil (ABNT2)"),
    ("fr", "Francés"),
    ("de", "Alemán"),
    ("jp", "Japonés (JIS)"),
];

struct Datos {
    basico: Basico,
}

impl Drop for Datos {
    fn drop(&mut self) {
        borrar(&mut self.basico.contrasena);
        borrar(&mut self.basico.super_sudo);
    }
}

fn borrar(clave: &mut [u8]) {
    for b in clave {
        // SEGURIDAD: referencia válida y exclusiva; volátil para que no se
        // omita por no leerse después.
        unsafe { core::ptr::write_volatile(b, 0) };
    }
}

impl Instalador<'_> {
    fn decir(&self, texto: &str) {
        self.t.escribir(texto);
        self.t.escribir("\n");
    }

    fn mal(&self, texto: &str) {
        if !texto.is_empty() {
            self.decir(&format!("\x1b[91m{}\x1b[0m", texto));
        }
    }

    fn leer(&self, pregunta: &str, oculto: bool) -> Result<String, String> {
        match self.t.leer_linea(pregunta, oculto) {
            Ok(Some(t)) => Ok(t),
            Ok(None) => Err(String::from(CORTADO)),
            // Sin terminal no hay a quién preguntar.
            Err(e) => {
                nv::eprintln!("instalador: la terminal no contesta: {} ({:?})", e.nombre(), e);
                nv::Proceso::salir(-(e as i64))
            }
        }
    }

    fn si(&self, pregunta: &str) -> Result<bool, String> {
        loop {
            match self.leer(&format!("{} (si/no): ", pregunta), false)?.trim() {
                "si" | "sí" => return Ok(true),
                "no" => return Ok(false),
                _ => self.decir("escriba «si» o «no»"),
            }
        }
    }

    /// Una clave escrita dos veces que mide lo que pide la regla.
    fn clave_nueva(&self, que: &str, minimo: usize) -> Result<Vec<u8>, String> {
        loop {
            let mut a = self.leer(&format!("{}: ", que), true)?.into_bytes();
            if let Err(e) = instalador::comprobar_clave(&a, minimo, MAX_CONTRASENA) {
                self.mal(&e);
                borrar(&mut a);
                continue;
            }
            let mut b = self.leer(&format!("{} (otra vez): ", que), true)?.into_bytes();
            let iguales = a == b;
            borrar(&mut b);
            if iguales {
                return Ok(a);
            }
            borrar(&mut a);
            self.mal("las dos no son iguales");
        }
    }

    fn largo_minimo(&self) -> usize {
        self.s.configuracion.entero("cuentas.largo_minimo").map_or(Politica::PREDETERMINADA.largo_minimo as usize, |n| n.max(1) as usize)
    }

    fn preguntar(&mut self) -> i64 {
        // Primero el teclado: con él se escribe todo lo demás, contraseñas incluidas.
        loop {
            match self.elegir_teclado() {
                Ok(t) => {
                    self.teclado = t;
                    break;
                }
                Err(e) => self.mal(&e),
            }
        }
        self.personalidad = loop {
            match self.personalidad() {
                Ok(p) => break p,
                Err(e) => self.mal(&e),
            }
        };
        // Rige ya, también con «nada»; al instalar se anota además en el disco.
        if let Err(f) = self.s.configuracion.fijar(entorno::linux::CLAVE_PERSONALIDAD, self.personalidad, None) {
            self.mal(&format!("no se pudo poner la personalidad «{}»: {}", self.personalidad, f));
        }
        loop {
            self.decir("\n¿Cómo quiere Nuvarok?");
            self.decir("  nada       la terminal pelada: no instala nada; usted hace todo.");
            self.decir("  lo básico  queda instalado con su cuenta, sin escritorio ni programas añadidos.");
            let hecho = match self.leer("Escriba «nada» o «lo básico»: ", false) {
                Ok(r) => match r.trim() {
                    "nada" => self.nada().map(Some),
                    "lo básico" | "lo basico" | "básico" | "basico" => self.basico(),
                    _ => Ok(None),
                },
                Err(e) => Err(e),
            };
            match hecho {
                Ok(Some(codigo)) => return codigo,
                Ok(None) => {}
                Err(e) => self.mal(&e),
            }
        }
    }

    fn nada(&mut self) -> Result<i64, String> {
        let estado = self.s.ancla.estado().map_err(|f| f.to_string())?;
        if !estado.definido && self.si("¿Definir ahora el super sudo, la llave del dueño?")? {
            let mut clave = self.clave_nueva("super sudo", self.largo_minimo())?;
            let hecho = self.s.ancla.definir(&clave);
            borrar(&mut clave);
            hecho.map_err(|f| format!("no se definió el super sudo: {}", f))?;
            self.decir("super sudo definido");
        }
        self.decir("No se instaló nada. «instalar» vuelve a preguntar; «ayuda» dice las órdenes.");
        Ok(0)
    }

    fn disco(&self) -> Result<Disco, String> {
        let mut discos = self.s.ancla.discos().map_err(|f| format!("no se pudieron ver los discos: {}", f))?;
        // En uno armado con varios no se podría arrancar.
        discos.retain(|d| !d.armado);
        if discos.is_empty() {
            return Err(String::from("no hay ningún disco"));
        }
        self.decir("\n¿En qué disco se instala?");
        for (i, d) in discos.iter().enumerate() {
            self.decir(&format!("  {}  {}", i + 1, instalador::describir(d)));
        }
        loop {
            let r = self.leer("Escriba el número del disco: ", false)?;
            match instalador::elegido(&r, discos.len()) {
                Some(i) => return Ok(discos.swap_remove(i)),
                None => self.mal(&format!("escriba un número del 1 al {}", discos.len())),
            }
        }
    }

    fn basico(&mut self) -> Result<Option<i64>, String> {
        if self.s.sistema.estado().map_err(|f| f.to_string())?.instalado {
            return Err(String::from("Nuvarok ya corre sobre una instalación en disco; no se reemplaza estando en uso"));
        }
        let disco = self.disco()?;
        let persona = loop {
            let n = self.leer("Su nombre de usuario: ", false)?;
            let n = n.trim();
            if nombre_valido(n) && n != NOMBRE_SERVICIO {
                break String::from(n);
            }
            self.mal("minúsculas, dígitos, «_», «-» y «.», sin empezar con dígito, «-» ni «.», hasta 32; «usuarios» está reservado");
        };
        let minimo = self.largo_minimo();
        let definido = self.s.ancla.estado().map_err(|f| f.to_string())?.definido;
        let mut datos = Datos { basico: Basico { persona, ..Basico::default() } };
        datos.basico.contrasena = self.clave_nueva("Su contraseña", minimo)?;
        datos.basico.super_sudo = if definido {
            self.leer("Super sudo (ya definido): ", true)?.into_bytes()
        } else {
            self.clave_nueva("Super sudo, la llave del dueño", minimo)?
        };
        // Los gestores son programas de Linux.
        self.distribucion = if self.personalidad == entorno::linux::PERSONALIDAD { self.gestor()? } else { None };
        self.decir(&format!(
            "Se trabajará en el disco «{}» ({} MiB): se agrega una partición {} en su espacio libre y Nuvarok se pone en su partición de arranque, junto a lo que tenga; lo demás del disco no cambia.",
            disco.nombre,
            disco.bytes() >> 20,
            NOMBRE_PARTICION
        ));
        loop {
            let hecho = self.hacer(&disco, &datos.basico);
            // Pase lo que pase, la llave no se queda levantada.
            if let Err(f) = self.s.ancla.bajar() {
                self.mal(&format!("no se pudo bajar el super sudo: {}", f));
            }
            let terminado = hecho.and_then(|()| {
                self.paso(Paso::Terminar);
                datos.basico.particion = self.creada.unwrap_or_default();
                self.s.sistema.instalado(&datos.basico).map_err(|f| format!("{}: {}", Paso::Terminar.que(), f))
            });
            match terminado {
                Ok(()) => break,
                Err(e) => {
                    self.mal(&e);
                    if !self.si("¿Volver a intentar?")? {
                        return Ok(None);
                    }
                }
            }
        }
        if let Some(id) = self.distribucion.clone() {
            self.descargar(&id);
        }
        self.decir("\nListo: Nuvarok quedó instalado, sin escritorio abierto y sin nada añadido.");
        self.decir("  «escritorio» entra al escritorio.");
        self.decir("  «configuracion guia» explica cómo cambiarlo todo.");
        Ok(Some(0))
    }

    /// Qué distribución de teclado; rige en cuanto se elige. `None`: se queda.
    fn elegir_teclado(&self) -> Result<Option<String>, String> {
        self.decir("\n¿Qué teclado? Se cambia cuando quiera con «teclado poner …».");
        for (i, (_, que)) in TECLADOS.iter().enumerate() {
            self.decir(&format!("  {}  {}", i + 1, que));
        }
        loop {
            let r = self.leer("Escriba el número, el nombre de cualquier otra («lista» las muestra) o nada para dejar el que está: ", false)?;
            let r = r.trim();
            if r.is_empty() {
                return Ok(None);
            }
            if r == "lista" {
                let nombres = teclado::distribuciones();
                self.decir(&nombres.join("  "));
                continue;
            }
            let nombre = r.parse::<usize>().ok().and_then(|n| TECLADOS.get(n.checked_sub(1)?)).map_or(r, |t| t.0);
            if !teclado::existe(nombre) {
                self.mal("no es ninguna distribución");
                continue;
            }
            if let Err(f) = self.s.configuracion.fijar("teclado.distribucion", nombre, None) {
                self.mal(&format!("no se pudo poner el teclado «{}»: {}", nombre, f));
            }
            return Ok(Some(String::from(nombre)));
        }
    }

    /// Qué personalidad tendrá la máquina (P-13).
    fn personalidad(&self) -> Result<&'static str, String> {
        self.decir("\n¿Qué personalidad? Se cambia cuando quiera con «configuracion fijar sistema.personalidad …».");
        for (i, (nombre, que)) in instalador::PERSONALIDADES.iter().enumerate() {
            self.decir(&format!("  {}  {:<8} {}", i + 1, nombre, que));
        }
        loop {
            let r = self.leer("Escriba el número o el nombre: ", false)?;
            match instalador::personalidad_elegida(&r) {
                Some(p) => return Ok(p),
                None => self.mal("no es ninguna de la lista"),
            }
        }
    }

    /// Qué gestor de paquetes, de los del catálogo (D-034). `None`: ninguno.
    fn gestor(&self) -> Result<Option<String>, String> {
        // Se pide hasta aquí: sin la personalidad de Linux ni siquiera se lanza.
        let pedido = self.s.sistema.canal(sesion::DISTRIBUCIONES).map(Distribuciones::nuevo);
        let catalogo = match pedido.and_then(|d| d.catalogo()) {
            Ok(c) if !c.is_empty() => c,
            otro => {
                let por_que = match otro {
                    Err(f) => f.to_string(),
                    Ok(_) => String::from("el catálogo está vacío"),
                };
                self.mal(&format!("No se puede ofrecer un gestor de paquetes: {}", por_que));
                self.decir("Después se instala con «distribuciones instalar <id>».");
                return Ok(None);
            }
        };
        self.decir("\n¿Qué gestor de paquetes? Se descarga al terminar (hace falta red).");
        for (i, d) in catalogo.iter().enumerate() {
            self.decir(&format!("  {}  {:<8} {}: {}", i + 1, d.gestor, d.nombre, d.descripcion));
        }
        self.decir("     ninguno");
        let gestores: Vec<&str> = catalogo.iter().map(|d| d.gestor.as_str()).collect();
        loop {
            let r = self.leer("Escriba el número, el gestor o «ninguno»: ", false)?;
            match instalador::gestor_elegido(&r, &gestores) {
                Some(i) => return Ok(i.and_then(|i| catalogo.get(i)).map(|d| d.id.clone())),
                None => self.mal("no es ninguno de la lista"),
            }
        }
    }

    /// Descarga la distribución en el sistema recién instalado. Si no se puede,
    /// se dice y la instalación queda terminada igual.
    fn descargar(&self, id: &str) {
        self.decir(&format!("\nDescargando «{}» (ctrl+C: seguir sin esperarla)…", id));
        if let Err(t) = self.esperar_descarga(id) {
            self.mal(&format!("No se instaló «{}»: {}", id, t));
            self.decir(&format!("Quedó anotada como su distribución: después, «distribuciones instalar {}».", id));
        }
    }

    fn esperar_descarga(&self, id: &str) -> Result<(), String> {
        // Las conexiones de antes de instalar ya no sirven: `sistema` da las de
        // la sesión nueva.
        let canal = |nombre| self.s.sistema.canal(nombre).map_err(|f| f.to_string());
        let ancla = Ancla::nueva(canal(sesion::ANCLA)?);
        let distribuciones = Distribuciones::nuevo(canal(sesion::DISTRIBUCIONES)?);
        // La que la estrena al terminar.
        let linux = Linux::nuevo(canal(sesion::LINUX)?);
        let en_curso = distribuciones.instalar(id, &ancla, &linux).map_err(|f| f.to_string())?;
        let mut anterior = String::new();
        loop {
            while let Ok(e) = self.t.leer(nv::tiempo::plazo_en(nv::tiempo::Duracion::CERO)) {
                if let Entrada::Tecla(k) = e
                    && k.es_ctrl('c')
                {
                    self.decir("\nSigue en segundo plano; «distribuciones» dice cómo va.");
                    return Ok(());
                }
            }
            match en_curso.siguiente(nv::tiempo::plazo_en(nv::tiempo::Duracion::desde_ms(200))) {
                Ok(Avance::Paso { texto, hecho, total }) => {
                    if !anterior.is_empty() && anterior != texto {
                        self.t.escribir("\n");
                    }
                    self.t.escribir(&format!("\r{}\x1b[K", renglon_de_paso(&texto, hecho, total)));
                    anterior = texto;
                }
                Ok(Avance::Lista) => {
                    self.decir("\nDistribución instalada, estrenada y probada.");
                    return Ok(());
                }
                Ok(Avance::SinEstrenar(t)) => {
                    self.t.escribir("\n");
                    self.mal(&format!("«{}» quedó instalada, pero sin estrenar: {}", id, t));
                    self.decir("Se vuelve a intentar con el primer «sudo».");
                    return Ok(());
                }
                Ok(Avance::Fallo(t)) => {
                    self.t.escribir("\n");
                    return Err(t);
                }
                Err(nv::Error::PlazoVencido | nv::Error::Interrumpido) => {}
                Err(e) => return Err(format!("se perdió el avance: {}", e.nombre())),
            }
        }
    }

    fn paso(&self, p: Paso) {
        let n = PLAN.iter().position(|x| *x == p).map_or(0, |i| i + 1);
        self.decir(&format!("[{}/{}] {}…", n, PLAN.len(), p.que()));
    }

    /// Todos los pasos menos el último.
    fn hacer(&mut self, disco: &Disco, datos: &Basico) -> Result<(), String> {
        let mut primero = 0;
        let mut cantidad = 0;
        for p in PLAN {
            if p == Paso::Terminar {
                break;
            }
            self.paso(p);
            let hecho = match p {
                Paso::Llave => self.llave(&datos.super_sudo),
                Paso::Paquete => self.leer_paquete(disco),
                Paso::Particion => self.particion(disco).map(|(a, b)| (primero, cantidad) = (a, b)),
                Paso::Formato => self.formato(disco, primero, cantidad),
                Paso::Montaje => self.montaje(disco, primero, cantidad),
                Paso::Contenido => self.contenido(),
                Paso::AlMedio => self.al_medio(),
                Paso::Arranque => self.arranque(disco),
                Paso::Terminar => Ok(()),
            };
            hecho.map_err(|e| if e == CORTADO { e } else { format!("falló «{}»: {}", p.que(), e) })?;
            self.decir("      hecho");
        }
        Ok(())
    }

    fn llave(&self, clave: &[u8]) -> Result<(), String> {
        let ancla = &self.s.ancla;
        if !ancla.estado().map_err(|f| f.to_string())?.definido {
            ancla.definir(clave).map_err(|f| f.to_string())?;
        }
        let que = proteccion::DISCOS | proteccion::SISTEMA | proteccion::ARRANQUE;
        ancla.levantar(que, 0, clave).map_err(|f| f.to_string())
    }

    fn particion(&mut self, disco: &Disco) -> Result<(u64, u64), String> {
        let tipo = gpt::guid_de_texto(TIPO_SISTEMA).ok_or("el tipo de partición de Nuvarok está mal escrito")?;
        // Por si quedó montada de un intento anterior.
        let _ = self.s.ancla.desmontar(PUNTO_DISCO);
        let mut b = self.s.ancla.bloques(disco, 0, disco.bloques);
        let mut tabla = match TablaGpt::leer(&mut b) {
            Ok(t) => t,
            // Un disco sin estrenar, o con otra clase de tabla.
            Err(e) if b.ultimo_fallo().is_none() && !disco.arranque => {
                let pregunta = format!("{}. ¿Escribir en «{}» una tabla nueva y vacía? Se pierde TODO lo que tenga el disco.", e, disco.nombre);
                if !self.si(&pregunta)? {
                    return Err(String::from("se dejó el disco como estaba"));
                }
                TablaGpt::nueva(disco.tamano_bloque, disco.bloques, azar()?)
            }
            Err(e) => return Err(completo(e, b.ultimo_fallo())),
        };
        let todas: Vec<(u32, [u8; 16])> = tabla.particiones.iter().map(|p| (p.indice, p.tipo)).collect();
        let anteriores = instalador::anteriores(&todas, &tipo);
        for indice in anteriores {
            let unica = tabla.particiones.iter().find(|p| p.indice == indice).map(|p| p.unica);
            if unica != self.creada
                && !self.si("Ya hay una partición NUVAROK-SISTEMA. ¿Reemplazarla? Se pierde lo que tiene.")?
            {
                return Err(String::from("se dejó la partición que había; no se cambió el disco"));
            }
            tabla.quitar(indice)?;
        }
        // La que creó un intento anterior pudo quedar a medias.
        if let Some((vieja, true)) = self.arranque.take()
            && let Some(p) = tabla.particiones.iter().find(|p| p.unica == vieja.unica).map(|p| p.indice)
        {
            tabla.quitar(p)?;
        }
        let mut sitio = instalador::elegir(&tabla.libres(), disco.tamano_bloque)?;
        let mut de_arranque = None;
        if let Some(paquete) = &self.paquete {
            let hay = arranque::destino(&self.s.ancla, disco, &tabla, paquete);
            de_arranque = Some(match hay {
                Some(p) => (p, false),
                None => {
                    let (suyo, resto) = instalador::separar(sitio, disco.tamano_bloque, tamano_arranque(paquete.hace_falta()))?;
                    sitio = resto;
                    (agregar_arranque(&mut tabla, suyo)?, true)
                }
            });
        }
        let (primero, cantidad) = sitio;
        let unica = azar()?;
        tabla.agregar(tipo, NOMBRE_PARTICION, primero, cantidad, unica)?;
        tabla.escribir(&mut b).map_err(|e| completo(e, b.ultimo_fallo()))?;
        self.creada = Some(unica);
        self.arranque = de_arranque;
        self.decir(&format!("      {} MiB desde el bloque {}", cantidad.saturating_mul(u64::from(disco.tamano_bloque)) >> 20, primero));
        Ok((primero, cantidad))
    }

    fn formato(&self, disco: &Disco, primero: u64, cantidad: u64) -> Result<(), String> {
        if let Some((p, true)) = &self.arranque {
            self.formato_arranque(disco, p)?;
        }
        let op = ext4::OpcionesFormato { etiqueta: String::from("NUVAROK"), uuid: azar()?, ahora_s: nv::tiempo::pared() / 1_000_000_000 };
        match ext4::formatear(self.s.ancla.bloques(disco, primero, cantidad), &op) {
            Ok(mut b) => b.vaciar().map_err(|e| completo(format!("{:?}", e), b.ultimo_fallo())),
            Err(e) => {
                let texto = e.to_string();
                Err(completo(texto, e.aparato.ultimo_fallo()))
            }
        }
    }

    fn montaje(&self, disco: &Disco, primero: u64, cantidad: u64) -> Result<(), String> {
        let fs = self.del_dueno()?;
        directorio(&fs, PUNTO_DISCO)?;
        let dijo = self.s.ancla.montar(disco.id, primero, cantidad, PUNTO_DISCO, "ext4", false).map_err(|f| f.to_string())?;
        if !dijo.is_empty() {
            self.decir(&format!("      {}", dijo));
        }
        Ok(())
    }

    fn del_dueno(&self) -> Result<Archivos, String> {
        self.s.ancla.archivos().map(Archivos::nuevo).map_err(|f| f.to_string())
    }

    fn contenido(&self) -> Result<(), String> {
        let fs = self.del_dueno()?;
        directorio(&fs, &format!("{}/sistema", PUNTO_DISCO))?;
        directorio(&fs, &format!("{}/personas", PUNTO_DISCO))?;
        let carpeta = format!("{}{}", PUNTO_DISCO, entorno::configuracion::CARPETA);
        directorio(&fs, &carpeta)?;
        // La elegida queda anotada aunque su descarga falle.
        let mut cambios = vec![(entorno::linux::CLAVE_PERSONALIDAD, self.personalidad)];
        cambios.extend(self.distribucion.iter().map(|d| ("linux.distribucion", d.as_str())));
        cambios.extend(self.teclado.iter().map(|t| ("teclado.distribucion", t.as_str())));
        for (nombre, texto) in configuracion::archivos_iniciales(&cambios) {
            let ruta = format!("{}/{}", carpeta, nombre);
            fs.escribir_archivo(&ruta, texto.as_bytes(), 0o644).map_err(|e| format!("{}: {}", ruta, e))?;
        }
        Ok(())
    }

    fn formato_arranque(&self, disco: &Disco, p: &InfoParticion) -> Result<(), String> {
        let azar = azar()?;
        let serie = u32::from_le_bytes([azar[0], azar[1], azar[2], azar[3]]);
        let mut b = self.s.ancla.bloques(disco, p.primer_lba, p.sectores());
        fat::formatear(&mut b, "NUVAROK", serie).map_err(|e| completo(e.to_string(), b.ultimo_fallo()))
    }

    /// Del disco desde el que corre Nuvarok. Si se instala en ese mismo disco,
    /// ya tiene lo que lo arranca.
    fn leer_paquete(&mut self, disco: &Disco) -> Result<(), String> {
        if !disco.arranque && self.paquete.is_none() {
            let discos = self.s.ancla.discos().map_err(|f| f.to_string())?;
            self.paquete = Some(arranque::del_disco_de_arranque(&self.s.ancla, &discos)?);
        }
        Ok(())
    }

    fn arranque(&self, disco: &Disco) -> Result<(), String> {
        let (Some(paquete), Some((p, _))) = (&self.paquete, &self.arranque) else { return Ok(()) };
        let puesto = arranque::poner(&self.s.ancla, &self.del_dueno()?, disco, p, paquete)?;
        // Un disco USB va de máquina en máquina: arranca por su cargador general.
        if !disco.interno && puesto.solo {
            return Ok(());
        }
        // Si hay un menú, él pregunta al encender y sigue siendo el primero.
        match arranque::registrar(&self.s.ancla, p, !puesto.menu) {
            Err(e) if puesto.menu || puesto.solo => {
                self.mal(&format!("El firmware no anotó a Nuvarok entre sus opciones de arranque: {}", e));
                Ok(())
            }
            r => r,
        }
    }

    /// Pone otra versión de Nuvarok en el disco donde está instalado: la de la
    /// imagen que se diga o la que está corriendo desde otro disco.
    fn actualizar(&mut self, args: &[String]) -> i64 {
        let hecho = self.leer("Super sudo: ", true).and_then(|clave| {
            let mut clave = clave.into_bytes();
            let hecho = self.llave(&clave);
            borrar(&mut clave);
            hecho
        });
        let hecho = hecho.and_then(|()| self.poner_version(args.first().map(String::as_str)));
        if let Err(f) = self.s.ancla.bajar() {
            self.mal(&format!("no se pudo bajar el super sudo: {}", f));
        }
        match hecho {
            Ok(()) => {
                self.decir("Listo: la versión nueva corre desde el próximo encendido. Lo suyo no cambió.");
                0
            }
            Err(e) => {
                self.mal(&e);
                1
            }
        }
    }

    fn poner_version(&mut self, imagen: Option<&str>) -> Result<(), String> {
        let ancla = &self.s.ancla;
        let fs = self.del_dueno()?;
        let montajes = fs.montajes().map_err(|e| e.to_string())?;
        let instalacion = montajes
            .iter()
            .find(|m| m.punto == PUNTO_DISCO)
            .and_then(|m| m.disco)
            .ok_or("Nuvarok no está instalado en ningún disco: «instalar» lo instala")?;
        let discos = ancla.discos().map_err(|f| f.to_string())?;
        // El disco que tiene, en ese mismo tramo, la partición de la instalación.
        let mut hallado = None;
        for d in &discos {
            let mut b = ancla.bloques(d, 0, d.bloques);
            let Ok(tabla) = TablaGpt::leer(&mut b) else { continue };
            let suya = |p: &InfoParticion| {
                gpt::guid_a_texto(&p.tipo).eq_ignore_ascii_case(TIPO_SISTEMA)
                    && (p.primer_lba, p.sectores()) == (instalacion.primero, instalacion.cantidad)
            };
            if d.interno == matches!(instalacion.origen, archivos::discos::Origen::Interno(_)) && tabla.particiones.iter().any(suya) {
                hallado = Some((d, tabla));
                break;
            }
        }
        let (disco, mut tabla) = hallado.ok_or("no se encontró el disco de la instalación")?;

        self.decir("Leyendo la versión nueva…");
        let paquete = match imagen {
            Some(ruta) => arranque::de_imagen(&fs, ruta)?,
            None if disco.arranque => {
                return Err(String::from("Nuvarok ya corre desde el disco donde está instalado: diga la imagen con «actualizar <imagen>»"));
            }
            None => arranque::del_disco_de_arranque(ancla, &discos)?,
        };
        let p = match arranque::destino(ancla, disco, &tabla, &paquete) {
            Some(p) => p,
            None => {
                let pide = tamano_arranque(paquete.hace_falta()) / u64::from(disco.tamano_bloque.max(1));
                let libre = tabla.libres().into_iter().find(|l| l.1 >= pide);
                let libre = libre.ok_or_else(|| {
                    format!(
                        "la versión nueva no cabe en la partición de arranque de «{}» junto a la que tiene, y para poner otra hacen falta {} MiB sin particionar",
                        disco.nombre,
                        tamano_arranque(paquete.hace_falta()) >> 20
                    )
                })?;
                let p = agregar_arranque(&mut tabla, (libre.0, pide))?;
                let mut b = ancla.bloques(disco, 0, disco.bloques);
                tabla.escribir(&mut b).map_err(|e| completo(e, b.ultimo_fallo()))?;
                self.formato_arranque(disco, &p)?;
                p
            }
        };
        self.decir(&format!("Poniéndola en «{}»…", disco.nombre));
        let disco = disco.clone();
        self.paquete = Some(paquete);
        self.arranque = Some((p, false));
        self.arranque(&disco)
    }

    /// `sistema` la monta por su cuenta al volver a levantar: aquí se suelta.
    fn al_medio(&self) -> Result<(), String> {
        self.del_dueno()?.vaciar_todo().map_err(|e| e.to_string())?;
        self.s.ancla.desmontar(PUNTO_DISCO).map_err(|f| f.to_string())
    }
}

fn agregar_arranque(tabla: &mut TablaGpt, (primero, cantidad): (u64, u64)) -> Result<InfoParticion, String> {
    let indice = tabla.agregar(arranque::tipo_efi()?, NOMBRE_ARRANQUE, primero, cantidad, azar()?)?;
    tabla.particiones.iter().find(|p| p.indice == indice).copied().ok_or_else(|| String::from("la partición de arranque no quedó en la tabla"))
}

fn azar() -> Result<[u8; 16], String> {
    let mut b = [0; 16];
    nv::llamada::azar_obtener(&mut b).map_err(|e| format!("sin números al azar: {}", e.nombre()))?;
    Ok(b)
}

fn completo(e: String, f: Option<entorno::Fallo>) -> String {
    match f {
        Some(f) => format!("{}: {}", e, f),
        None => e,
    }
}

fn directorio(fs: &Archivos, ruta: &str) -> Result<(), String> {
    match fs.crear_directorio(ruta, 0o755) {
        Err(e) if e.archivos() != Some(ErrorArchivos::YaExiste) => Err(format!("{}: {}", ruta, e)),
        _ => Ok(()),
    }
}
