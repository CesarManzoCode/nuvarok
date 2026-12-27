//! Un intérprete de PostScript (PostScript Language Reference, 3.ª ed.) con lo que
//! usan los documentos que se mandan a imprimir: la pila, los diccionarios, el
//! control, el dibujo, las fuentes y las imágenes. Cada `showpage` entrega una
//! hoja. Lo que falta: `restore` no deshace lo definido (solo el estado gráfico) y
//! las fuentes compuestas no se dibujan.

mod basicos;
mod graficos;
mod imagenes;
mod letras;
mod objetos;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::{Rc, Weak};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::camino::Matriz;
use crate::lienzo::Lienzo;
use objetos::{Arr, Cad, Clave, Dicc, Diccionario, Ficha, Fichero, Obj, ficha};

/// Los pasos de un programa como mucho.
const PASOS: u64 = 300_000_000;
const OPERANDOS: usize = 200_000;
const MARCOS: usize = 10_000;
/// Lo que se puede crear en listas y cadenas.
const MEMORIA: usize = 768 << 20;
/// Las hojas de un documento.
const PAGINAS: usize = 2000;

/// A dónde van las hojas.
pub struct Destino<'a> {
    pub lienzo: &'a mut Lienzo,
    /// Cómo se pone en la hoja una página de ese ancho y alto en puntos (con el
    /// origen abajo a la izquierda).
    pub matriz: &'a mut dyn FnMut(f64, f64) -> Matriz,
    /// Una página terminada; `false` para no seguir.
    pub entregar: &'a mut dyn FnMut(&Lienzo) -> Result<bool, String>,
}

/// Por qué se corta una operación.
pub(crate) enum Fallo {
    /// Un error de PostScript, por su nombre.
    Error(&'static str),
    /// El documento acaba (`quit` o no se quieren más hojas).
    Fin,
    /// No se puede seguir.
    Grave(String),
}

pub(crate) type Hecho = Result<(), Fallo>;

pub(crate) enum Marco {
    Cosa(Obj),
    Proc(Arr, usize),
    Archivo(Rc<Fichero>),
    Para { i: f64, paso: f64, fin: f64, enteros: bool, proc: Obj },
    Repetir { quedan: i64, proc: Obj },
    Bucle(Obj),
    ParaTodo { cosas: Vec<Obj>, de_a: usize, i: usize, proc: Obj },
    /// El límite de un `stopped`.
    Parada,
}

pub(crate) struct Interprete<'a> {
    pila: Vec<Obj>,
    dicts: Vec<Dicc>,
    ejec: Vec<Marco>,
    sistema: Dicc,
    global: Dicc,
    errores: Dicc,
    fuentes_dicc: Dicc,
    g: graficos::Grafico,
    gpila: Vec<graficos::Grafico>,
    fuentes: Vec<Rc<letras::Fuente>>,
    destino: Destino<'a>,
    avisos: BTreeSet<String>,
    creados_dicc: Vec<Weak<RefCell<Diccionario>>>,
    creadas_listas: Vec<Weak<RefCell<Vec<Obj>>>>,
    pasos: u64,
    memoria: usize,
    paginas: usize,
    /// El tamaño de página en puntos.
    pagina: (f64, f64),
    /// Se ha pintado algo desde la última hoja.
    pintada: bool,
    azar: u32,
    hondura: u32,
    /// El avance que dio el último glifo de Type 3.
    ancho_glifo: (f64, f64),
}

/// Los ciclos entre diccionarios y listas no se liberan solos.
impl Drop for Interprete<'_> {
    fn drop(&mut self) {
        for d in self.creados_dicc.drain(..).filter_map(|d| d.upgrade()) {
            if let Ok(mut d) = d.try_borrow_mut() {
                d.mapa.clear();
            }
        }
        for l in self.creadas_listas.drain(..).filter_map(|l| l.upgrade()) {
            if let Ok(mut l) = l.try_borrow_mut() {
                l.clear();
            }
        }
    }
}

/// Interpreta el programa entero. Devuelve cuántas páginas salieron y lo que no
/// salió como debía.
pub fn interpretar(datos: Vec<u8>, pagina: (f64, f64), destino: Destino) -> Result<(usize, Vec<String>), String> {
    // Los archivos de Windows envuelven el programa en una cabecera binaria.
    let datos = match datos.get(..12) {
        Some(&[0xC5, 0xD0, 0xD3, 0xC6, a, b, c, d, e, f, g, h]) => {
            let desde = u32::from_le_bytes([a, b, c, d]) as usize;
            let largo = u32::from_le_bytes([e, f, g, h]) as usize;
            datos.get(desde..desde.saturating_add(largo).min(datos.len())).unwrap_or(&[]).to_vec()
        }
        _ => datos,
    };
    let mut i = Interprete::nuevo(pagina, destino)?;
    i.empezar_hoja();
    i.ejec.push(Marco::Archivo(Fichero::datos(Rc::new(datos))));
    let fin = i.correr(0);
    match fin {
        Ok(()) | Err(Fallo::Fin) => {}
        Err(Fallo::Grave(e)) => return Err(e),
        Err(Fallo::Error(e)) => {
            if i.paginas == 0 && !i.pintada {
                return Err(alloc::format!("error de PostScript: {e}"));
            }
            i.avisar(alloc::format!("error de PostScript: {e}; el documento queda cortado"));
        }
    }
    // Lo pintado sin `showpage` también sale (los EPS no lo llevan).
    if i.pintada && i.paginas == 0 {
        match i.entregar() {
            Ok(()) | Err(Fallo::Fin) => {}
            Err(Fallo::Grave(e)) => return Err(e),
            Err(Fallo::Error(e)) => return Err(e.to_string()),
        }
    }
    Ok((i.paginas, i.avisos.iter().cloned().collect()))
}

impl<'a> Interprete<'a> {
    fn nuevo(pagina: (f64, f64), destino: Destino<'a>) -> Result<Interprete<'a>, String> {
        let nuevo_dicc = || Rc::new(RefCell::new(Diccionario { mapa: BTreeMap::new(), capacidad: 500 }));
        let (sistema, global, usuario, errores, fuentes_dicc) =
            (nuevo_dicc(), nuevo_dicc(), nuevo_dicc(), nuevo_dicc(), nuevo_dicc());
        let mut i = Interprete {
            pila: Vec::new(),
            dicts: alloc::vec![sistema.clone(), global.clone(), usuario.clone()],
            ejec: Vec::new(),
            sistema,
            global,
            errores,
            fuentes_dicc,
            g: graficos::Grafico::nuevo(Matriz::IDENTIDAD, destino.lienzo.todo()),
            gpila: Vec::new(),
            fuentes: Vec::new(),
            destino,
            avisos: BTreeSet::new(),
            creados_dicc: Vec::new(),
            creadas_listas: Vec::new(),
            pasos: 0,
            memoria: 0,
            paginas: 0,
            pagina,
            pintada: false,
            azar: 1,
            hondura: 0,
            ancho_glifo: (0.0, 0.0),
        };
        for d in [&i.sistema, &i.global, &usuario, &i.errores, &i.fuentes_dicc] {
            i.creados_dicc.push(Rc::downgrade(d));
        }
        i.definir_sistema(usuario);
        Ok(i)
    }

    pub(crate) fn avisar(&mut self, aviso: impl Into<String>) {
        if self.avisos.len() < 32 {
            self.avisos.insert(aviso.into());
        }
    }

    pub(crate) fn gastar(&mut self, bytes: usize) -> Hecho {
        self.memoria = self.memoria.saturating_add(bytes);
        if self.memoria > MEMORIA { Err(Fallo::Error("VMerror")) } else { Ok(()) }
    }

    pub(crate) fn lista(&mut self, v: Vec<Obj>) -> Result<Arr, Fallo> {
        self.gastar(v.len().saturating_mul(32) + 64)?;
        let largo = v.len();
        let lista = Rc::new(RefCell::new(v));
        // Se recuerdan para romper los ciclos al acabar.
        if largo > 0 {
            if self.creadas_listas.len() >= 1 << 16 {
                self.creadas_listas.retain(|l| l.strong_count() > 0);
            }
            self.creadas_listas.push(Rc::downgrade(&lista));
        }
        Ok(Arr { lista, desde: 0, largo })
    }

    pub(crate) fn dicc(&mut self, capacidad: usize) -> Result<Dicc, Fallo> {
        self.gastar(128)?;
        let d = Rc::new(RefCell::new(Diccionario { mapa: BTreeMap::new(), capacidad }));
        if self.creados_dicc.len() >= 1 << 16 {
            self.creados_dicc.retain(|d| d.strong_count() > 0);
        }
        self.creados_dicc.push(Rc::downgrade(&d));
        Ok(d)
    }

    pub(crate) fn cadena(&mut self, v: Vec<u8>) -> Result<Obj, Fallo> {
        self.gastar(v.len() + 32)?;
        Ok(Obj::Cadena(Cad::nueva(v), false))
    }

    // La pila de operandos.

    pub(crate) fn meter(&mut self, o: Obj) -> Hecho {
        if self.pila.len() >= OPERANDOS {
            return Err(Fallo::Error("stackoverflow"));
        }
        self.pila.push(o);
        Ok(())
    }

    pub(crate) fn sacar(&mut self) -> Result<Obj, Fallo> {
        self.pila.pop().ok_or(Fallo::Error("stackunderflow"))
    }

    pub(crate) fn numero(&mut self) -> Result<f64, Fallo> {
        self.sacar()?.numero().ok_or(Fallo::Error("typecheck"))
    }

    pub(crate) fn numeros<const N: usize>(&mut self) -> Result<[f64; N], Fallo> {
        let mut v = [0.0; N];
        for h in v.iter_mut().rev() {
            *h = self.numero()?;
        }
        Ok(v)
    }

    pub(crate) fn entero(&mut self) -> Result<i64, Fallo> {
        match self.sacar()? {
            Obj::Entero(n) => Ok(n),
            Obj::Real(r) => Ok(r as i64),
            _ => Err(Fallo::Error("typecheck")),
        }
    }

    pub(crate) fn natural(&mut self) -> Result<usize, Fallo> {
        usize::try_from(self.entero()?).map_err(|_| Fallo::Error("rangecheck"))
    }

    pub(crate) fn logico(&mut self) -> Result<bool, Fallo> {
        match self.sacar()? {
            Obj::Logico(b) => Ok(b),
            _ => Err(Fallo::Error("typecheck")),
        }
    }

    pub(crate) fn procedimiento(&mut self) -> Result<Obj, Fallo> {
        match self.sacar()? {
            o @ (Obj::Lista(..) | Obj::Operador(_) | Obj::Nombre(..) | Obj::Cadena(..) | Obj::Archivo(..)) => Ok(o),
            _ => Err(Fallo::Error("typecheck")),
        }
    }

    pub(crate) fn un_dicc(&mut self) -> Result<Dicc, Fallo> {
        match self.sacar()? {
            Obj::Dicc(d) => Ok(d),
            Obj::Fuente(k) => Ok(self.fuentes.get(k).ok_or(Fallo::Error("invalidfont"))?.dicc.clone()),
            _ => Err(Fallo::Error("typecheck")),
        }
    }

    /// Los números de una lista.
    pub(crate) fn numeros_de(o: &Obj) -> Result<Vec<f64>, Fallo> {
        match o {
            Obj::Lista(a, _) => a.copia().iter().map(|o| o.numero().ok_or(Fallo::Error("typecheck"))).collect(),
            _ => Err(Fallo::Error("typecheck")),
        }
    }

    pub(crate) fn buscar(&self, clave: &Clave) -> Option<(Dicc, Obj)> {
        self.dicts.iter().rev().find_map(|d| d.borrow().mapa.get(clave).map(|v| (d.clone(), v.clone())))
    }

    // La ejecución.

    fn apilar(&mut self, m: Marco) -> Hecho {
        if self.ejec.len() >= MARCOS {
            return Err(Fallo::Error("execstackoverflow"));
        }
        self.ejec.push(m);
        Ok(())
    }

    /// Ejecuta un objeto como lo haría `exec`.
    pub(crate) fn ejecutar(&mut self, o: Obj) -> Hecho {
        match o {
            Obj::Operador(n) => self.operador(n),
            Obj::Nombre(n, true) => {
                let Some((_, v)) = self.buscar(&Clave::Nombre(n.clone())) else {
                    self.errores.borrow_mut().mapa.insert(Clave::Nombre("command".into()), Obj::Nombre(n, true));
                    return Err(Fallo::Error("undefined"));
                };
                match v {
                    Obj::Lista(a, true) => self.apilar(Marco::Proc(a, 0)),
                    Obj::Operador(n) => self.operador(n),
                    Obj::Nombre(_, true) => self.apilar(Marco::Cosa(v)),
                    Obj::Cadena(_, true) | Obj::Archivo(_, true) => self.ejecutar(v),
                    Obj::Nulo => Ok(()),
                    v => self.meter(v),
                }
            }
            Obj::Lista(a, true) => self.apilar(Marco::Proc(a, 0)),
            Obj::Cadena(c, true) => self.apilar(Marco::Archivo(Fichero::datos(Rc::new(c.copia())))),
            Obj::Archivo(f, true) => self.apilar(Marco::Archivo(f)),
            Obj::Nulo => Ok(()),
            o => self.meter(o),
        }
    }

    /// Lo que sale de un programa o de un procedimiento: los procedimientos
    /// escritos se quedan en la pila.
    fn encontrar(&mut self, o: Obj) -> Hecho {
        match o {
            Obj::Lista(_, true) => self.meter(o),
            o => self.ejecutar(o),
        }
    }

    /// Llama a un procedimiento y vuelve cuando acaba (para los que se llaman desde
    /// dentro: glifos de Type 3, fuentes de datos, tintes).
    pub(crate) fn llamar(&mut self, proc: Obj) -> Hecho {
        if self.hondura >= 24 {
            return Err(Fallo::Error("limitcheck"));
        }
        self.hondura += 1;
        let base = self.ejec.len();
        let r = self.ejecutar(proc).and_then(|()| self.correr(base));
        self.hondura -= 1;
        r
    }

    /// Ejecuta hasta que la pila de ejecución vuelva a `base`.
    pub(crate) fn correr(&mut self, base: usize) -> Hecho {
        while self.ejec.len() > base {
            self.pasos += 1;
            if self.pasos > PASOS {
                return Err(Fallo::Grave(String::from("el programa PostScript no acaba: se deja")));
            }
            if let Err(f) = self.paso() {
                match f {
                    Fallo::Error(nombre) => self.parar(base, Some(nombre))?,
                    f => return Err(f),
                }
            }
        }
        Ok(())
    }

    /// Deshace hasta el `stopped` más cercano (por encima de `base`).
    pub(crate) fn parar(&mut self, base: usize, error: Option<&'static str>) -> Hecho {
        let Some(k) = self.ejec.iter().rposition(|m| matches!(m, Marco::Parada)).filter(|&k| k >= base) else {
            self.ejec.truncate(base);
            return Err(error.map_or(Fallo::Fin, Fallo::Error));
        };
        if let Some(n) = error {
            let mut e = self.errores.borrow_mut();
            e.mapa.insert(Clave::Nombre("errorname".into()), Obj::nombre(n, false));
            e.mapa.insert(Clave::Nombre("newerror".into()), Obj::Logico(true));
        }
        self.ejec.truncate(k);
        self.meter(Obj::Logico(true))
    }

    fn paso(&mut self) -> Hecho {
        let Some(marco) = self.ejec.last_mut() else { return Ok(()) };
        match marco {
            Marco::Proc(a, i) => {
                let (o, ultimo) = (a.en(*i), *i + 1 >= a.largo);
                *i += 1;
                if ultimo {
                    // Antes de ejecutar lo último: así la recursión de cola no crece.
                    self.ejec.pop();
                }
                match o {
                    Some(o) => self.encontrar(o),
                    None => Ok(()),
                }
            }
            Marco::Archivo(f) => {
                let f = f.clone();
                match ficha(&f).map_err(Fallo::Grave)? {
                    None => {
                        self.ejec.pop();
                        Ok(())
                    }
                    Some(Ficha::Objeto(Obj::Nombre(n, true))) if n.starts_with("//") => {
                        let v = self.buscar(&Clave::Nombre(n[2..].into())).ok_or(Fallo::Error("undefined"))?.1;
                        self.meter(v)
                    }
                    Some(Ficha::Objeto(o)) => self.encontrar(o),
                    Some(Ficha::Abre) => {
                        let p = self.leer_procedimiento(&f, 0)?;
                        self.meter(p)
                    }
                    Some(Ficha::Cierra) => Err(Fallo::Error("syntaxerror")),
                }
            }
            Marco::Para { i, paso, fin, enteros, proc } => {
                let v = *i;
                if (*paso > 0.0 && v > *fin) || (*paso < 0.0 && v < *fin) || *paso == 0.0 && v != *fin {
                    self.ejec.pop();
                    return Ok(());
                }
                *i += *paso;
                let proc = proc.clone();
                let o = if *enteros { Obj::Entero(v as i64) } else { Obj::Real(v) };
                self.meter(o)?;
                self.ejecutar(proc)
            }
            Marco::Repetir { quedan, proc } => {
                if *quedan <= 0 {
                    self.ejec.pop();
                    return Ok(());
                }
                *quedan -= 1;
                let proc = proc.clone();
                self.ejecutar(proc)
            }
            Marco::Bucle(proc) => {
                let proc = proc.clone();
                self.ejecutar(proc)
            }
            Marco::ParaTodo { cosas, de_a, i, proc } => {
                if *i >= cosas.len() {
                    self.ejec.pop();
                    return Ok(());
                }
                let desde = *i;
                *i += *de_a;
                let proc = proc.clone();
                let trozo: Vec<Obj> = cosas.get(desde..desde + *de_a).unwrap_or(&[]).to_vec();
                for o in trozo {
                    self.meter(o)?;
                }
                self.ejecutar(proc)
            }
            Marco::Cosa(o) => {
                let o = o.clone();
                self.ejec.pop();
                self.ejecutar(o)
            }
            Marco::Parada => {
                self.ejec.pop();
                self.meter(Obj::Logico(false))
            }
        }
    }

    fn leer_procedimiento(&mut self, f: &Fichero, hondura: u32) -> Result<Obj, Fallo> {
        if hondura > 64 {
            return Err(Fallo::Error("limitcheck"));
        }
        let mut v = Vec::new();
        loop {
            match ficha(f).map_err(Fallo::Grave)? {
                None => return Err(Fallo::Error("syntaxerror")),
                Some(Ficha::Cierra) => break,
                Some(Ficha::Abre) => v.push(self.leer_procedimiento(f, hondura + 1)?),
                Some(Ficha::Objeto(Obj::Nombre(n, true))) if n.starts_with("//") => {
                    v.push(self.buscar(&Clave::Nombre(n[2..].into())).ok_or(Fallo::Error("undefined"))?.1);
                }
                Some(Ficha::Objeto(o)) => v.push(o),
            }
            if v.len() > 100_000 {
                return Err(Fallo::Error("limitcheck"));
            }
        }
        Ok(Obj::Lista(self.lista(v)?, true))
    }

    /// El archivo del programa que se está leyendo.
    pub(crate) fn archivo_actual(&self) -> Option<Rc<Fichero>> {
        self.ejec.iter().rev().find_map(|m| match m {
            Marco::Archivo(f) => Some(f.clone()),
            _ => None,
        })
    }

    pub(crate) fn operador(&mut self, n: &'static str) -> Hecho {
        if let Some(r) = self.basico(n) {
            return r;
        }
        if let Some(r) = self.grafico(n) {
            return r;
        }
        if let Some(r) = self.de_letras(n) {
            return r;
        }
        if let Some(r) = self.de_imagenes(n) {
            return r;
        }
        Err(Fallo::Error("undefined"))
    }

    /// Una hoja en blanco con el estado gráfico de partida.
    pub(crate) fn empezar_hoja(&mut self) {
        let (w, h) = self.pagina;
        let m = (self.destino.matriz)(w, h);
        self.destino.lienzo.blanquear();
        let todo = self.destino.lienzo.todo();
        self.g.reiniciar(m, todo);
        self.pintada = false;
    }

    pub(crate) fn entregar(&mut self) -> Hecho {
        self.paginas += 1;
        let seguir = (self.destino.entregar)(self.destino.lienzo).map_err(Fallo::Grave)?;
        if !seguir {
            return Err(Fallo::Fin);
        }
        if self.paginas >= PAGINAS {
            return Err(Fallo::Grave(String::from("el documento PostScript pasa de 2000 páginas")));
        }
        Ok(())
    }
}
