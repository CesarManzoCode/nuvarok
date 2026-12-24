//! La interfaz general de los sistemas de archivos (`comun::archivos`).
//!
//! Dos partes, sin tocar ningún disco ni aparato:
//! - Las reglas de permisos, credenciales, nombres, tiempos, errores y
//!   capacidades, probadas con valores conocidos.
//! - El rasgo `SistemaArchivos` usado como `dyn`, sobre un volumen de prueba
//!   hecho de memoria (`Memoria`, más abajo). No es un formato de disco: solo
//!   existe para comprobar que cada operación de la interfaz se puede
//!   llamar, y que el contrato que explica el módulo se puede cumplir.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::*;
use comun::bloques::ErrorBloques;

use crate::informe::{Falla, Informe, dice, exigir};

type R = Result<String, Falla>;

fn nodo(tipo: TipoNodo, permisos: u16, dueno: u32, grupo: u32) -> Atributos {
    let t = Tiempo::ORIGEN;
    Atributos {
        nodo: 1,
        tipo,
        permisos: Permisos(permisos),
        dueno,
        grupo,
        tamano: 0,
        enlaces: 1,
        bloques: 0,
        aparato: None,
        acceso: t,
        modificacion: t,
        cambio: t,
        creacion: t,
    }
}

pub fn ejecutar(informe: &mut Informe) {
    informe.seccion("interfaz de sistemas de archivos (comun::archivos)");
    informe.probar("permisos: bits, clases y tiempos", tipos);
    informe.probar("permite: dueño, grupo y otros", regla_general);
    informe.probar("permite: credencial con todos los permisos", todos_los_permisos);
    informe.probar("cambiar permisos, dueño, grupo y tiempos", cambios_de_atributos);
    informe.probar("bit pegajoso, creación y herencia de grupo", pegajoso_y_creacion);
    informe.probar("nombres y errores", nombres_y_errores);
    informe.probar_con("volumen de prueba como dyn SistemaArchivos", |d| volumen(d));
}

fn tipos() -> R {
    let p = Permisos(0o4755);
    exigir(p.contiene(Permisos::FIJAR_USUARIO) && !p.contiene(Permisos::PEGAJOSO), || "bits especiales mal".into())?;
    exigir(p.de_clase(Clase::Dueno) == Acceso(7), || "clase dueño de 4755 debía ser rwx".into())?;
    exigir(p.de_clase(Clase::Grupo) == Acceso(5), || "clase grupo de 4755 debía ser r-x".into())?;
    exigir(p.de_clase(Clase::Otros) == Acceso(5), || "clase otros de 4755 debía ser r-x".into())?;
    exigir(Permisos::desde_bits(0xFFFF) == Permisos::TODOS, || "desde_bits debía recortar a 0o7777".into())?;
    exigir(p.sin(Permisos::FIJAR_USUARIO) == Permisos(0o755), || "sin() mal".into())?;
    exigir(Permisos(0o640).con(Permisos::PEGAJOSO).contiene(Permisos(0o1640)), || "con() mal".into())?;
    exigir(!Permisos(0o600).alguno_ejecutable() && Permisos(0o001).alguno_ejecutable(), || "alguno_ejecutable mal".into())?;
    let antes = Tiempo::nuevo(-1, 500_000_000);
    let despues = Tiempo::nuevo(0, 1);
    exigir(antes < despues && Tiempo::ORIGEN < despues, || "el orden de Tiempo no sigue segundos y nanosegundos".into())?;
    exigir(Tiempo::nuevo(1, 1_000_000_000).es_valido() == false, || "nanosegundos fuera de rango aceptados".into())?;
    let e = Etiqueta::nueva("NUVAROK".as_bytes());
    exigir(e.como_texto() == Some("NUVAROK") && !e.es_vacia() && Etiqueta::VACIA.es_vacia(), || "Etiqueta mal".into())?;
    let larga = "ñ".repeat(MAX_ETIQUETA);
    let c = Etiqueta::nueva(larga.as_bytes());
    exigir(c.como_texto().is_some() && c.como_bytes().len() <= MAX_ETIQUETA, || "la etiqueta larga se cortó a la mitad de un carácter".into())?;
    let c = Capacidades::ENLACES_DUROS | Capacidades::PERMISOS;
    exigir(c.contiene(Capacidades::PERMISOS) && !c.contiene(Capacidades::DUENOS) && !c.sin(Capacidades::PERMISOS).contiene(Capacidades::PERMISOS), || "Capacidades mal".into())?;
    Ok(dice("Permisos, Tiempo, Etiqueta y Capacidades", format!("{:?}", c)))
}

fn regla_general() -> R {
    let archivo = nodo(TipoNodo::Archivo, 0o640, 1000, 100);
    let dueno = Credencial::nueva(1000, 5);
    let mut del_grupo = Credencial::nueva(2000, 5);
    del_grupo.agregar_grupo(100);
    let otro = Credencial::nueva(3000, 5);
    exigir(permite(&archivo, &dueno, Acceso::LEER | Acceso::ESCRIBIR), || "el dueño debía leer y escribir 640".into())?;
    exigir(!permite(&archivo, &dueno, Acceso::EJECUTAR), || "el dueño no debía ejecutar 640".into())?;
    exigir(permite(&archivo, &del_grupo, Acceso::LEER), || "el grupo (adicional) debía leer 640".into())?;
    exigir(!permite(&archivo, &del_grupo, Acceso::ESCRIBIR), || "el grupo no debía escribir 640".into())?;
    exigir(!permite(&archivo, &otro, Acceso::LEER), || "otros no debían leer 640".into())?;
    exigir(permite(&archivo, &otro, Acceso::NADA), || "pedir nada siempre se permite".into())?;
    // Solo cuenta la primera clase que aplica: un dueño sin lectura no lee aunque otros sí.
    let cerrado = nodo(TipoNodo::Archivo, 0o044, 1000, 100);
    exigir(!permite(&cerrado, &dueno, Acceso::LEER) && permite(&cerrado, &otro, Acceso::LEER), || "la clase del dueño debía ganar sobre la de otros".into())?;
    exigir(clase_de(&archivo, &dueno) == Clase::Dueno && clase_de(&archivo, &del_grupo) == Clase::Grupo && clase_de(&archivo, &otro) == Clase::Otros, || "clase_de mal".into())?;
    exigir(del_grupo.es_miembro(5) && del_grupo.es_miembro(100) && !del_grupo.es_miembro(7), || "es_miembro mal".into())?;
    let mut llena = Credencial::nueva(1, 1);
    let mut cabian = 0;
    for g in 0..(MAX_GRUPOS as u32 + 3) {
        if llena.agregar_grupo(g + 10) {
            cabian += 1;
        }
    }
    exigir(cabian == MAX_GRUPOS && llena.grupos_adicionales().len() == MAX_GRUPOS, || format!("cupieron {} grupos adicionales, el máximo es {}", cabian, MAX_GRUPOS))?;
    let dir = nodo(TipoNodo::Directorio, 0o750, 1000, 100);
    exigir(permite(&dir, &del_grupo, Acceso::LEER | Acceso::EJECUTAR) && !permite(&dir, &otro, Acceso::EJECUTAR), || "buscar en un directorio mal".into())?;
    Ok(dice("640 y 750 contra dueño, grupo adicional y otros", "ok"))
}

fn todos_los_permisos() -> R {
    let rey = Credencial::dueno_de_la_maquina(1000, 1000);
    let cerrado = nodo(TipoNodo::Archivo, 0o000, 7, 7);
    exigir(permite(&cerrado, &rey, Acceso::LEER | Acceso::ESCRIBIR), || "con todos los permisos debía leer y escribir 000".into())?;
    exigir(!permite(&cerrado, &rey, Acceso::EJECUTAR), || "no se puede ejecutar un archivo sin ningún bit de ejecución".into())?;
    let ejecutable = nodo(TipoNodo::Archivo, 0o001, 7, 7);
    exigir(permite(&ejecutable, &rey, Acceso::EJECUTAR), || "con un bit de ejecución cualquiera debía ejecutar".into())?;
    let dir = nodo(TipoNodo::Directorio, 0o000, 7, 7);
    exigir(permite(&dir, &rey, Acceso::EJECUTAR | Acceso::ESCRIBIR), || "buscar y escribir en un directorio 000 debía pasar".into())?;
    Ok(dice("000 y 001 con la credencial del dueño de la máquina", "ok"))
}

fn cambios_de_atributos() -> R {
    let a = nodo(TipoNodo::Archivo, 0o4754, 1000, 100);
    let dueno = Credencial::nueva(1000, 100);
    let mut miembro = Credencial::nueva(1000, 5);
    miembro.agregar_grupo(200);
    let otro = Credencial::nueva(3000, 100);
    let rey = Credencial::dueno_de_la_maquina(1, 1);
    exigir(puede_cambiar_permisos(&a, &dueno) && puede_cambiar_permisos(&a, &rey) && !puede_cambiar_permisos(&a, &otro), || "puede_cambiar_permisos mal".into())?;
    exigir(puede_cambiar_dueno(&a, &rey, Some(5), Some(5)), || "con todos los permisos debía cambiar dueño y grupo".into())?;
    exigir(!puede_cambiar_dueno(&a, &dueno, Some(5), None), || "el dueño no debía regalar el archivo".into())?;
    exigir(puede_cambiar_dueno(&a, &miembro, None, Some(200)), || "el dueño debía poder pasar el archivo a un grupo suyo".into())?;
    exigir(!puede_cambiar_dueno(&a, &miembro, None, Some(300)), || "el dueño no debía pasarlo a un grupo ajeno".into())?;
    exigir(!puede_cambiar_dueno(&a, &otro, None, None), || "un ajeno no debía cambiar nada".into())?;
    exigir(permisos_al_cambiar(&a, &miembro, Permisos(0o2755)) == Permisos(0o755), || "debía quitarse fijar grupo a quien no es del grupo".into())?;
    exigir(permisos_al_cambiar(&a, &dueno, Permisos(0o2755)) == Permisos(0o2755), || "un miembro del grupo conserva fijar grupo".into())?;
    exigir(permisos_al_cambiar_dueno(&a, &dueno) == Permisos(0o754), || "al cambiar de dueño se pierden los bits de fijar".into())?;
    exigir(permisos_al_cambiar_dueno(&a, &rey) == a.permisos, || "con todos los permisos los bits se conservan".into())?;
    let dir = nodo(TipoNodo::Directorio, 0o2755, 1000, 100);
    exigir(permisos_al_cambiar_dueno(&dir, &dueno) == dir.permisos, || "un directorio conserva fijar grupo".into())?;
    exigir(puede_cambiar_tiempos(&a, &dueno, false) && !puede_cambiar_tiempos(&a, &otro, false), || "tiempos arbitrarios: solo el dueño".into())?;
    let escribible = nodo(TipoNodo::Archivo, 0o666, 1000, 100);
    exigir(puede_cambiar_tiempos(&escribible, &otro, true) && !puede_cambiar_tiempos(&escribible, &otro, false), || "«tocar» debía permitirse a quien puede escribir".into())?;
    let t = Tiempo::de_segundos(10);
    let pide = Cambios { permisos: Some(Permisos(0o600)), modificacion: Some(t), ..Cambios::NINGUNO };
    exigir(Cambios::NINGUNO.es_vacio() && !pide.es_vacio(), || "Cambios::es_vacio mal".into())?;
    exigir(comprobar_cambios(&a, &dueno, &pide, false).is_ok(), || "el dueño debía poder cambiar permisos y tiempos".into())?;
    exigir(comprobar_cambios(&a, &otro, &pide, false) == Err(ErrorArchivos::NoPermitido), || "un ajeno debía recibir NoPermitido".into())?;
    let tam = Cambios { tamano: Some(0), ..Cambios::NINGUNO };
    exigir(comprobar_cambios(&a, &otro, &tam, false) == Err(ErrorArchivos::SinPermiso), || "truncar sin poder escribir debía fallar".into())?;
    Ok(dice("chmod, chown, chgrp, tiempos y truncar", "ok"))
}

fn pegajoso_y_creacion() -> R {
    let tmp = nodo(TipoNodo::Directorio, 0o1777, 0, 0);
    let abierto = nodo(TipoNodo::Directorio, 0o777, 0, 0);
    let mio = nodo(TipoNodo::Archivo, 0o600, 1000, 100);
    let ajeno = nodo(TipoNodo::Archivo, 0o666, 2000, 100);
    let yo = Credencial::nueva(1000, 100);
    let dueno_tmp = Credencial::nueva(0, 0);
    let rey = Credencial::dueno_de_la_maquina(5, 5);
    exigir(puede_quitar_entrada(&tmp, &mio, &yo), || "con pegajoso, el dueño del nodo debía poder quitarlo".into())?;
    exigir(!puede_quitar_entrada(&tmp, &ajeno, &yo), || "con pegajoso, no se quita lo ajeno".into())?;
    exigir(puede_quitar_entrada(&tmp, &ajeno, &dueno_tmp), || "con pegajoso, el dueño del directorio quita lo ajeno".into())?;
    exigir(puede_quitar_entrada(&tmp, &ajeno, &rey), || "con todos los permisos se quita todo".into())?;
    exigir(puede_quitar_entrada(&abierto, &ajeno, &yo), || "sin pegajoso solo importa poder escribir el directorio".into())?;
    let cerrado = nodo(TipoNodo::Directorio, 0o555, 1000, 100);
    exigir(!puede_quitar_entrada(&cerrado, &mio, &yo) && !puede_crear_entrada(&cerrado, &yo), || "sin escribir el directorio no se quita ni se crea".into())?;
    let con_grupo = nodo(TipoNodo::Directorio, 0o2775, 0, 42);
    let (d, g, p) = propiedad_de_nodo_nuevo(&con_grupo, &yo, TipoNodo::Directorio, Permisos(0o755));
    exigir(d == 1000 && g == 42 && p.contiene(Permisos::FIJAR_GRUPO), || format!("directorio nuevo en uno con fijar grupo: dueño {}, grupo {}, permisos {:o}", d, g, p.0))?;
    let (d, g, p) = propiedad_de_nodo_nuevo(&con_grupo, &yo, TipoNodo::Archivo, Permisos(0o644));
    exigir(d == 1000 && g == 42 && p == Permisos(0o644), || "archivo nuevo hereda el grupo pero no el bit".into())?;
    let (_, g, _) = propiedad_de_nodo_nuevo(&abierto, &yo, TipoNodo::Archivo, Permisos(0o644));
    exigir(g == 100, || "sin fijar grupo, el grupo es el principal del usuario".into())?;
    Ok(dice("/tmp 1777, directorio cerrado y grupo heredado", "ok"))
}

fn nombres_y_errores() -> R {
    exigir(comprobar_nombre(b"archivo.txt").is_ok() && comprobar_nombre("ñandú".as_bytes()).is_ok(), || "nombres válidos rechazados".into())?;
    for malo in [&b""[..], b".", b"..", b"a/b", b"a\0b"] {
        exigir(comprobar_nombre(malo) == Err(ErrorArchivos::NombreInvalido), || format!("{:?} debía ser NombreInvalido", malo))?;
    }
    let largo = vec![b'x'; MAX_NOMBRE + 1];
    exigir(comprobar_nombre(&largo) == Err(ErrorArchivos::NombreLargo), || "un nombre de MAX_NOMBRE+1 debía ser NombreLargo".into())?;
    exigir(comprobar_nombre(&largo[..MAX_NOMBRE]).is_ok(), || "un nombre de MAX_NOMBRE bytes debía valer".into())?;
    let casos = [
        ErrorArchivos::NoExiste,
        ErrorArchivos::YaExiste,
        ErrorArchivos::NoEsDirectorio,
        ErrorArchivos::EsDirectorio,
        ErrorArchivos::DirectorioNoVacio,
        ErrorArchivos::SinPermiso,
        ErrorArchivos::NoPermitido,
        ErrorArchivos::SoloLectura,
        ErrorArchivos::SinEspacio,
        ErrorArchivos::SinNodos,
        ErrorArchivos::NombreLargo,
        ErrorArchivos::NombreInvalido,
        ErrorArchivos::DemasiadosEnlaces,
        ErrorArchivos::ArchivoGrande,
        ErrorArchivos::Ocupado,
        ErrorArchivos::CruceDeVolumenes,
        ErrorArchivos::NoSoportado,
        ErrorArchivos::NodoInvalido,
        ErrorArchivos::ArgumentoInvalido,
        ErrorArchivos::EnlaceLargo,
        ErrorArchivos::DemasiadosSimbolicos,
        ErrorArchivos::SinMemoria,
        ErrorArchivos::Corrupto { texto: "firma", numero: 0xEF53 },
        ErrorArchivos::Bloques(ErrorBloques::SoloLectura),
    ];
    for (i, c) in casos.iter().enumerate() {
        exigir(!c.nombre().is_empty(), || format!("el error {} no tiene nombre", i))?;
        for otro in &casos[i + 1..] {
            exigir(c.nombre() != otro.nombre() || matches!(c, ErrorArchivos::Corrupto { .. }), || format!("«{}» repetido", c.nombre()))?;
        }
    }
    let texto = ErrorArchivos::Corrupto { texto: "firma", numero: 0xEF53 }.to_string();
    exigir(texto.contains("firma") && texto.contains("0xef53"), || format!("Display de Corrupto sin detalle: «{}»", texto))?;
    exigir(ErrorArchivos::from(ErrorBloques::SoloLectura) == ErrorArchivos::Bloques(ErrorBloques::SoloLectura), || "From<ErrorBloques> mal".into())?;
    Ok(dice(format!("{} errores con nombre", casos.len()), texto))
}

// ---------------------------------------------------------------------------
// Volumen de prueba en memoria
// ---------------------------------------------------------------------------

struct Entrada {
    nombre: Vec<u8>,
    nodo: Nodo,
}

struct Nodito {
    atr: Atributos,
    datos: Vec<u8>,
    entradas: Vec<Entrada>,
    padre: Nodo,
}

/// Un volumen que vive en memoria y cumple el contrato de la interfaz. No es
/// un formato: no tiene bloques ni aparato.
struct Memoria {
    nodos: Vec<Option<Nodito>>,
    solo_lectura: bool,
    hora: Tiempo,
}

impl Memoria {
    fn nuevo(solo_lectura: bool) -> Memoria {
        let mut m = Memoria { nodos: vec![None], solo_lectura, hora: Tiempo::ORIGEN };
        let mut atr = nodo(TipoNodo::Directorio, 0o755, 0, 0);
        atr.nodo = 1;
        atr.enlaces = 2;
        m.nodos.push(Some(Nodito { atr, datos: Vec::new(), entradas: Vec::new(), padre: 1 }));
        m
    }

    fn n(&mut self, nodo: Nodo) -> Result<&mut Nodito, ErrorArchivos> {
        self.nodos.get_mut(nodo as usize).and_then(|n| n.as_mut()).ok_or(ErrorArchivos::NodoInvalido)
    }

    fn escribible(&self) -> Result<(), ErrorArchivos> {
        if self.solo_lectura { Err(ErrorArchivos::SoloLectura) } else { Ok(()) }
    }

    fn directorio(&mut self, nodo: Nodo) -> Result<&mut Nodito, ErrorArchivos> {
        let n = self.n(nodo)?;
        if n.atr.tipo != TipoNodo::Directorio { Err(ErrorArchivos::NoEsDirectorio) } else { Ok(n) }
    }

    fn agregar(&mut self, directorio: Nodo, nombre: &[u8], mut atr: Atributos, datos: Vec<u8>) -> Result<Nodo, ErrorArchivos> {
        self.escribible()?;
        comprobar_nombre(nombre)?;
        if self.directorio(directorio)?.entradas.iter().any(|e| e.nombre == nombre) {
            return Err(ErrorArchivos::YaExiste);
        }
        let numero = self.nodos.len() as Nodo;
        atr.nodo = numero;
        atr.creacion = self.hora;
        atr.modificacion = self.hora;
        atr.cambio = self.hora;
        atr.acceso = self.hora;
        let es_dir = atr.tipo == TipoNodo::Directorio;
        if es_dir {
            atr.enlaces = 2;
        }
        self.nodos.push(Some(Nodito { atr, datos, entradas: Vec::new(), padre: directorio }));
        let d = self.directorio(directorio)?;
        d.entradas.push(Entrada { nombre: nombre.to_vec(), nodo: numero });
        if es_dir {
            d.atr.enlaces += 1;
        }
        Ok(numero)
    }

    fn quitar(&mut self, directorio: Nodo, nombre: &[u8], dir: bool) -> Result<Desenlace, ErrorArchivos> {
        self.escribible()?;
        let destino = self.buscar(directorio, nombre)?;
        let n = self.n(destino)?;
        match (dir, n.atr.tipo == TipoNodo::Directorio) {
            (true, false) => return Err(ErrorArchivos::NoEsDirectorio),
            (false, true) => return Err(ErrorArchivos::EsDirectorio),
            _ => {}
        }
        if dir && !n.entradas.is_empty() {
            return Err(ErrorArchivos::DirectorioNoVacio);
        }
        let restantes = if dir { 0 } else { n.atr.enlaces - 1 };
        n.atr.enlaces = restantes;
        let d = self.directorio(directorio)?;
        d.entradas.retain(|e| e.nombre != nombre);
        if dir {
            d.atr.enlaces -= 1;
        }
        Ok(Desenlace { nodo: destino, enlaces_restantes: restantes })
    }
}

impl SistemaArchivos for Memoria {
    fn raiz(&self) -> Nodo {
        1
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades::ENLACES_DUROS
            | Capacidades::ENLACES_SIMBOLICOS
            | Capacidades::PERMISOS
            | Capacidades::DUENOS
            | Capacidades::MAYUSCULAS
            | Capacidades::BORRAR_ABIERTOS
            | Capacidades::RENOMBRAR_ATOMICO
    }

    fn info_volumen(&mut self) -> Result<InfoVolumen, ErrorArchivos> {
        let usados = self.nodos.iter().flatten().count() as u64;
        Ok(InfoVolumen {
            formato: "memoria",
            tamano_bloque: 4096,
            bloques_totales: 1024,
            bloques_libres: 1024 - usados,
            bloques_disponibles: 1024 - usados,
            nodos_totales: 1024,
            nodos_libres: 1024 - usados,
            nombre_maximo: MAX_NOMBRE as u32,
            tamano_maximo_archivo: 1 << 20,
            solo_lectura: self.solo_lectura,
            identificador: Some([7; 16]),
            etiqueta: Some(Etiqueta::nueva(b"PRUEBA")),
        })
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    fn poner_hora(&mut self, ahora: Tiempo) {
        self.hora = ahora;
    }

    fn vaciar(&mut self) -> Result<(), ErrorArchivos> {
        Ok(())
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Nodo, ErrorArchivos> {
        let d = self.directorio(directorio)?;
        match nombre {
            b"." => Ok(directorio),
            b".." => Ok(d.padre),
            _ => d.entradas.iter().find(|e| e.nombre == nombre).map(|e| e.nodo).ok_or(ErrorArchivos::NoExiste),
        }
    }

    fn atributos(&mut self, nodo: Nodo) -> Result<Atributos, ErrorArchivos> {
        Ok(self.n(nodo)?.atr)
    }

    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let n = self.n(nodo)?;
        if n.atr.tipo != TipoNodo::EnlaceSimbolico {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let c = n.datos.len().min(destino.len());
        destino[..c].copy_from_slice(&n.datos[..c]);
        Ok(n.datos.len())
    }

    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> Result<LecturaDirectorio, ErrorArchivos> {
        let padre = self.directorio(directorio)?.padre;
        let mut lista: Vec<(Nodo, TipoNodo, Vec<u8>)> = vec![
            (directorio, TipoNodo::Directorio, b".".to_vec()),
            (padre, TipoNodo::Directorio, b"..".to_vec()),
        ];
        let hijos: Vec<(Nodo, Vec<u8>)> = self.directorio(directorio)?.entradas.iter().map(|e| (e.nodo, e.nombre.clone())).collect();
        for (h, nombre) in hijos {
            let tipo = self.n(h)?.atr.tipo;
            lista.push((h, tipo, nombre));
        }
        let mut pos = posicion;
        let mut entregadas = 0;
        while let Some((nodo, tipo, nombre)) = lista.get(pos as usize) {
            if !entrega(EntradaDirectorio { nodo: *nodo, tipo: *tipo, nombre }) {
                return Ok(LecturaDirectorio { siguiente: pos, termino: false, entregadas });
            }
            pos += 1;
            entregadas += 1;
        }
        Ok(LecturaDirectorio { siguiente: pos, termino: true, entregadas })
    }

    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let n = self.n(nodo)?;
        if n.atr.tipo == TipoNodo::Directorio {
            return Err(ErrorArchivos::EsDirectorio);
        }
        let inicio = (posicion as usize).min(n.datos.len());
        let c = destino.len().min(n.datos.len() - inicio);
        destino[..c].copy_from_slice(&n.datos[inicio..inicio + c]);
        Ok(c)
    }

    fn escribir(&mut self, nodo: Nodo, posicion: u64, origen: &[u8]) -> Result<usize, ErrorArchivos> {
        self.escribible()?;
        let hora = self.hora;
        let n = self.n(nodo)?;
        if n.atr.tipo == TipoNodo::Directorio {
            return Err(ErrorArchivos::EsDirectorio);
        }
        let fin = posicion.checked_add(origen.len() as u64).filter(|f| *f <= 1 << 20).ok_or(ErrorArchivos::ArchivoGrande)? as usize;
        if n.datos.len() < fin {
            n.datos.resize(fin, 0);
        }
        n.datos[posicion as usize..fin].copy_from_slice(origen);
        n.atr.tamano = n.datos.len() as u64;
        n.atr.modificacion = hora;
        n.atr.cambio = hora;
        Ok(origen.len())
    }

    fn truncar(&mut self, nodo: Nodo, tamano: u64) -> Result<(), ErrorArchivos> {
        self.escribible()?;
        let n = self.n(nodo)?;
        if n.atr.tipo == TipoNodo::Directorio {
            return Err(ErrorArchivos::EsDirectorio);
        }
        if tamano > 1 << 20 {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        n.datos.resize(tamano as usize, 0);
        n.atr.tamano = tamano;
        Ok(())
    }

    fn cambiar_atributos(&mut self, nodo: Nodo, c: &Cambios) -> Result<Atributos, ErrorArchivos> {
        self.escribible()?;
        if let Some(t) = c.tamano {
            self.truncar(nodo, t)?;
        }
        let hora = self.hora;
        let n = self.n(nodo)?;
        if let Some(p) = c.permisos {
            n.atr.permisos = p;
        }
        if let Some(d) = c.dueno {
            n.atr.dueno = d;
        }
        if let Some(g) = c.grupo {
            n.atr.grupo = g;
        }
        n.atr.acceso = c.acceso.unwrap_or(n.atr.acceso);
        n.atr.modificacion = c.modificacion.unwrap_or(n.atr.modificacion);
        n.atr.creacion = c.creacion.unwrap_or(n.atr.creacion);
        n.atr.cambio = c.cambio.unwrap_or(hora);
        Ok(n.atr)
    }

    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> Result<Nodo, ErrorArchivos> {
        if nuevo.tipo == TipoNodo::EnlaceSimbolico || nuevo.tipo.es_aparato() != nuevo.aparato.is_some() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let mut atr = nodo(nuevo.tipo, nuevo.permisos.0, nuevo.dueno, nuevo.grupo);
        atr.aparato = nuevo.aparato;
        self.agregar(directorio, nombre, atr, Vec::new())
    }

    fn crear_simbolico(&mut self, directorio: Nodo, nombre: &[u8], destino: &[u8], dueno: u32, grupo: u32) -> Result<Nodo, ErrorArchivos> {
        if destino.len() > MAX_ENLACE_SIMBOLICO {
            return Err(ErrorArchivos::EnlaceLargo);
        }
        let mut atr = nodo(TipoNodo::EnlaceSimbolico, 0o777, dueno, grupo);
        atr.tamano = destino.len() as u64;
        self.agregar(directorio, nombre, atr, destino.to_vec())
    }

    fn enlazar(&mut self, directorio: Nodo, nombre: &[u8], nodo: Nodo) -> Result<(), ErrorArchivos> {
        self.escribible()?;
        comprobar_nombre(nombre)?;
        if self.n(nodo)?.atr.tipo == TipoNodo::Directorio {
            return Err(ErrorArchivos::EsDirectorio);
        }
        if self.directorio(directorio)?.entradas.iter().any(|e| e.nombre == nombre) {
            return Err(ErrorArchivos::YaExiste);
        }
        self.n(nodo)?.atr.enlaces += 1;
        self.directorio(directorio)?.entradas.push(Entrada { nombre: nombre.to_vec(), nodo });
        Ok(())
    }

    fn desenlazar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.quitar(directorio, nombre, false)
    }

    fn quitar_directorio(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        self.quitar(directorio, nombre, true)
    }

    fn renombrar(&mut self, od: Nodo, on: &[u8], dd: Nodo, dn: &[u8]) -> Result<Option<Desenlace>, ErrorArchivos> {
        self.escribible()?;
        comprobar_nombre(on)?;
        comprobar_nombre(dn)?;
        let origen = self.buscar(od, on)?;
        self.directorio(dd)?;
        let mut reemplazado = None;
        if let Ok(existente) = self.buscar(dd, dn) {
            if existente == origen {
                return Ok(None);
            }
            let dir_origen = self.n(origen)?.atr.tipo == TipoNodo::Directorio;
            let dir_destino = self.n(existente)?.atr.tipo == TipoNodo::Directorio;
            reemplazado = Some(match (dir_origen, dir_destino) {
                (true, false) => return Err(ErrorArchivos::NoEsDirectorio),
                (false, true) => return Err(ErrorArchivos::EsDirectorio),
                (true, true) => self.quitar(dd, dn, true)?,
                (false, false) => self.quitar(dd, dn, false)?,
            });
        }
        // Un directorio no entra en sí mismo ni en sus descendientes.
        let mut sube = dd;
        loop {
            if sube == origen {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
            let padre = self.n(sube)?.padre;
            if padre == sube {
                break;
            }
            sube = padre;
        }
        self.directorio(od)?.entradas.retain(|e| e.nombre != on);
        self.directorio(dd)?.entradas.push(Entrada { nombre: dn.to_vec(), nodo: origen });
        if self.n(origen)?.atr.tipo == TipoNodo::Directorio && od != dd {
            self.n(origen)?.padre = dd;
            self.directorio(od)?.atr.enlaces -= 1;
            self.directorio(dd)?.atr.enlaces += 1;
        }
        Ok(reemplazado)
    }

    fn liberar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        let n = self.n(nodo)?;
        if n.atr.enlaces != 0 {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        self.nodos[nodo as usize] = None;
        Ok(())
    }
}

fn espera<T: core::fmt::Debug>(r: Result<T, ErrorArchivos>, e: ErrorArchivos, que: &str) -> Result<(), Falla> {
    match r {
        Err(x) if x == e => Ok(()),
        otro => Err(Falla::texto(format!("{}: se esperaba «{}» y llegó {:?}", que, e, otro))),
    }
}

fn fs<T>(r: Result<T, ErrorArchivos>, que: &str) -> Result<T, Falla> {
    r.map_err(|e| Falla::texto(format!("{}: {}", que, e)))
}

fn volumen(detalle: &mut Vec<String>) -> R {
    let mut propio = Memoria::nuevo(false);
    // Todo desde aquí por `dyn`, como lo hará el árbol de nombres.
    let v: &mut dyn SistemaArchivos = &mut propio;
    let raiz = v.raiz();
    v.poner_hora(Tiempo::nuevo(1_000, 5));
    let caps = v.capacidades();
    detalle.push(format!("capacidades: {:?}", caps));
    exigir(caps.contiene(Capacidades::ENLACES_DUROS | Capacidades::PERMISOS), || "capacidades mal".into())?;
    let info = fs(v.info_volumen(), "info_volumen")?;
    exigir(info.formato == "memoria" && info.etiqueta == Some(Etiqueta::nueva(b"PRUEBA")) && !info.solo_lectura, || "info_volumen mal".into())?;
    detalle.push(format!("{:?}", info));

    // Crear, escribir, leer.
    let docs = fs(v.crear(raiz, b"docs", &NodoNuevo::directorio(Permisos(0o755), 1000, 100)), "crear directorio")?;
    let a = fs(v.crear(docs, b"a.txt", &NodoNuevo::archivo(Permisos(0o644), 1000, 100)), "crear archivo")?;
    espera(v.crear(docs, b"a.txt", &NodoNuevo::archivo(Permisos(0o644), 1, 1)), ErrorArchivos::YaExiste, "crear repetido")?;
    espera(v.crear(docs, b"a/b", &NodoNuevo::archivo(Permisos(0o644), 1, 1)), ErrorArchivos::NombreInvalido, "crear con /")?;
    espera(v.crear(a, b"x", &NodoNuevo::archivo(Permisos(0o644), 1, 1)), ErrorArchivos::NoEsDirectorio, "crear dentro de un archivo")?;
    exigir(fs(v.escribir(a, 0, b"hola mundo"), "escribir")? == 10, || "escribir debía devolver 10".into())?;
    exigir(fs(v.escribir(a, 14, b"fin"), "escribir con hueco")? == 3, || "escribir con hueco".into())?;
    let mut b = [0xAAu8; 32];
    let n = fs(v.leer(a, 0, &mut b), "leer")?;
    exigir(&b[..n] == b"hola mundo\0\0\0\0fin", || format!("el contenido leído no es el escrito: {:?}", &b[..n]))?;
    exigir(fs(v.leer(a, 17, &mut b), "leer en el final")? == 0 && fs(v.leer(a, 999, &mut b), "leer después del final")? == 0, || "leer en o después del final debía dar 0".into())?;
    espera(v.leer(docs, 0, &mut b), ErrorArchivos::EsDirectorio, "leer un directorio")?;
    let at = fs(v.atributos(a), "atributos")?;
    exigir(at.tamano == 17 && at.tipo == TipoNodo::Archivo && at.modificacion == Tiempo::nuevo(1_000, 5), || format!("atributos mal: {:?}", at))?;
    fs(v.truncar(a, 4), "truncar")?;
    exigir(fs(v.leer(a, 0, &mut b), "leer truncado")? == 4, || "truncar a 4 debía dejar 4 bytes".into())?;
    let nuevos = fs(v.cambiar_atributos(a, &Cambios { permisos: Some(Permisos(0o600)), dueno: Some(7), ..Cambios::NINGUNO }), "cambiar atributos")?;
    exigir(nuevos.permisos == Permisos(0o600) && nuevos.dueno == 7 && nuevos.grupo == 100, || "cambiar_atributos mal".into())?;
    espera(v.escribir(a, u64::MAX - 1, b"xx"), ErrorArchivos::ArchivoGrande, "escribir pasado del máximo")?;

    // Búsqueda, `.` y `..`.
    exigir(fs(v.buscar(docs, b"a.txt"), "buscar")? == a && fs(v.buscar(docs, b"."), "buscar .")? == docs, || "buscar mal".into())?;
    exigir(fs(v.buscar(docs, b".."), "buscar ..")? == raiz && fs(v.buscar(raiz, b".."), "buscar .. en la raíz")? == raiz, || "`..` mal".into())?;
    espera(v.buscar(docs, b"no-esta"), ErrorArchivos::NoExiste, "buscar ausente")?;
    espera(v.buscar(9999, b"x"), ErrorArchivos::NodoInvalido, "buscar en nodo inválido")?;

    // Otros tipos y enlaces.
    let aparato = NodoNuevo { tipo: TipoNodo::AparatoCaracteres, permisos: Permisos(0o600), dueno: 0, grupo: 0, aparato: Some(Aparato { mayor: 1, menor: 3 }) };
    let nulo = fs(v.crear(docs, b"nulo", &aparato), "crear aparato")?;
    exigir(fs(v.atributos(nulo), "atributos del aparato")?.aparato == Some(Aparato { mayor: 1, menor: 3 }), || "aparato mal".into())?;
    let tub = fs(v.crear(docs, b"tuberia", &NodoNuevo { tipo: TipoNodo::Tuberia, permisos: Permisos(0o600), dueno: 0, grupo: 0, aparato: None }), "crear tubería")?;
    fs(v.crear(docs, b"enchufe", &NodoNuevo { tipo: TipoNodo::Enchufe, permisos: Permisos(0o600), dueno: 0, grupo: 0, aparato: None }), "crear enchufe")?;
    exigir(fs(v.atributos(tub), "atributos de la tubería")?.tipo == TipoNodo::Tuberia, || "tipo de tubería mal".into())?;
    let s = fs(v.crear_simbolico(docs, b"enlace", b"a.txt", 1000, 100), "crear simbólico")?;
    let mut corto = [0u8; 3];
    exigir(fs(v.leer_simbolico(s, &mut corto), "leer simbólico")? == 5 && &corto == b"a.t", || "leer_simbolico debía devolver el largo total y cortar".into())?;
    espera(v.leer_simbolico(a, &mut corto), ErrorArchivos::ArgumentoInvalido, "leer como simbólico un archivo")?;
    fs(v.enlazar(docs, b"duro", a), "enlazar")?;
    exigir(fs(v.atributos(a), "atributos")?.enlaces == 2, || "enlazar debía subir a 2 los enlaces".into())?;
    espera(v.enlazar(docs, b"dir", docs), ErrorArchivos::EsDirectorio, "enlazar un directorio")?;

    // Lectura de directorio con corte.
    let mut nombres: Vec<String> = Vec::new();
    let mut pos = 0;
    let mut vueltas = 0;
    loop {
        let mut en_vuelta = 0;
        let lectura = fs(
            v.leer_directorio(docs, pos, &mut |e| {
                if en_vuelta == 3 {
                    return false;
                }
                en_vuelta += 1;
                nombres.push(String::from_utf8_lossy(e.nombre).into_owned());
                true
            }),
            "leer_directorio",
        )?;
        vueltas += 1;
        pos = lectura.siguiente;
        if lectura.termino {
            break;
        }
        exigir(vueltas < 20, || "leer_directorio no termina".into())?;
    }
    let esperados = [".", "..", "a.txt", "nulo", "tuberia", "enchufe", "enlace", "duro"];
    exigir(nombres == esperados, || format!("entradas leídas {:?}, se esperaba {:?}", nombres, esperados))?;
    detalle.push(format!("directorio leído en {} vueltas de 3 entradas con corte: {}", vueltas, nombres.join(" ")));

    // Desenlazar, huérfanos y liberar.
    let d1 = fs(v.desenlazar(docs, b"a.txt"), "desenlazar")?;
    exigir(d1 == Desenlace { nodo: a, enlaces_restantes: 1 } && !d1.quedo_huerfano(), || format!("desenlace mal: {:?}", d1))?;
    let d2 = fs(v.desenlazar(docs, b"duro"), "desenlazar el último")?;
    exigir(d2.quedo_huerfano(), || "sin nombres debía quedar huérfano".into())?;
    exigir(fs(v.atributos(a), "el huérfano sigue vivo")?.enlaces == 0, || "el huérfano debía seguir vivo hasta liberar".into())?;
    fs(v.liberar(a), "liberar")?;
    espera(v.atributos(a), ErrorArchivos::NodoInvalido, "atributos de un nodo liberado")?;
    espera(v.liberar(docs), ErrorArchivos::ArgumentoInvalido, "liberar un nodo con enlaces")?;
    espera(v.desenlazar(raiz, b"docs"), ErrorArchivos::EsDirectorio, "desenlazar un directorio")?;
    espera(v.quitar_directorio(raiz, b"docs"), ErrorArchivos::DirectorioNoVacio, "quitar directorio con cosas")?;

    // Renombrar.
    let x = fs(v.crear(docs, b"x", &NodoNuevo::archivo(Permisos(0o644), 1, 1)), "crear x")?;
    let y = fs(v.crear(raiz, b"y", &NodoNuevo::archivo(Permisos(0o644), 1, 1)), "crear y")?;
    let r = fs(v.renombrar(docs, b"x", raiz, b"y"), "renombrar sobre un archivo")?;
    exigir(r == Some(Desenlace { nodo: y, enlaces_restantes: 0 }) && fs(v.buscar(raiz, b"y"), "buscar y")? == x, || format!("renombrar con reemplazo mal: {:?}", r))?;
    espera(v.buscar(docs, b"x"), ErrorArchivos::NoExiste, "el origen debía desaparecer")?;
    espera(v.renombrar(raiz, b"y", raiz, b"docs"), ErrorArchivos::EsDirectorio, "archivo sobre directorio")?;
    espera(v.renombrar(raiz, b"docs", raiz, b"y"), ErrorArchivos::NoEsDirectorio, "directorio sobre archivo")?;
    espera(v.renombrar(raiz, b"docs", docs, b"adentro"), ErrorArchivos::ArgumentoInvalido, "directorio dentro de sí mismo")?;
    espera(v.renombrar(raiz, b"docs", raiz, b".."), ErrorArchivos::NombreInvalido, "destino «..»")?;
    let otro = fs(v.crear(raiz, b"otro", &NodoNuevo::directorio(Permisos(0o755), 1000, 100)), "crear otro")?;
    fs(v.renombrar(raiz, b"otro", docs, b"movido"), "mover un directorio")?;
    exigir(fs(v.buscar(otro, b".."), "buscar .. del movido")? == docs, || "el `..` del directorio movido debía ser el padre nuevo".into())?;
    fs(v.quitar_directorio(docs, b"movido"), "quitar directorio vacío")?;

    // Barrera y solo lectura.
    fs(v.vaciar(), "vaciar")?;
    let mut ro = Memoria::nuevo(true);
    let r: &mut dyn SistemaArchivos = &mut ro;
    exigir(r.solo_lectura() && fs(r.info_volumen(), "info de solo lectura")?.solo_lectura, || "el volumen de solo lectura no lo dice".into())?;
    let raiz = r.raiz();
    espera(r.crear(raiz, b"a", &NodoNuevo::archivo(Permisos(0o644), 0, 0)), ErrorArchivos::SoloLectura, "crear en solo lectura")?;
    espera(r.crear_simbolico(raiz, b"a", b"b", 0, 0), ErrorArchivos::SoloLectura, "simbólico en solo lectura")?;
    espera(r.desenlazar(raiz, b"a"), ErrorArchivos::SoloLectura, "desenlazar en solo lectura")?;
    espera(r.renombrar(raiz, b"a", raiz, b"b"), ErrorArchivos::SoloLectura, "renombrar en solo lectura")?;
    espera(r.truncar(raiz, 0), ErrorArchivos::SoloLectura, "truncar en solo lectura")?;
    espera(r.cambiar_atributos(raiz, &Cambios::NINGUNO), ErrorArchivos::SoloLectura, "cambiar atributos en solo lectura")?;
    fs(r.vaciar(), "vaciar en solo lectura")?;
    Ok(dice("operaciones de la interfaz por dyn", "todas respondieron según el contrato"))
}
