//! Árboles de extents: el mapa de un archivo como rangos contiguos de
//! bloques. La raíz está en `i_block` del nodo (hasta 4 entradas); cada nivel
//! de más es un bloque con encabezado, entradas y, con `metadata_csum`, una
//! suma al final.
//!
//! Un extent se parte, se une con el vecino cuando es contiguo, se corta por
//! la cola al truncar y se pasa de «sin inicializar» a «inicializado» al
//! escribir. Los árboles crecen hacia abajo cuando la raíz se llena y se
//! dividen por el medio, salvo al agregar al final, que abre un nodo nuevo
//! para que un archivo que crece en orden no deje nodos a medias.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::crc::crc32c;
use crate::formato::*;
use crate::volumen::{R, Volumen};

/// Un extent: `largo` bloques del archivo desde `lb`, en `pb` del volumen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ext {
    pub lb: u32,
    pub largo: u32,
    pub pb: u64,
    pub sin_iniciar: bool,
}

impl Ext {
    pub fn fin(&self) -> u64 {
        self.lb as u64 + self.largo as u64
    }
}

/// Qué hay en un bloque lógico de un archivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mapeo {
    /// Sin asignar hasta el bloque `hasta` (sin incluir).
    Hueco { hasta: u64 },
    /// `cantidad` bloques seguidos desde `fisico`.
    Mapeado { fisico: u64, cantidad: u64, sin_iniciar: bool },
}

/// Un nodo del árbol: la raíz (en el nodo) o un bloque.
#[derive(Clone)]
pub(crate) struct NodoExt {
    pub bloque: Option<u64>,
    pub d: Vec<u8>,
}

const SIN_POS: usize = usize::MAX;

impl NodoExt {
    pub fn entradas(&self) -> usize {
        l16(&self.d, 2) as usize
    }
    pub fn maximo(&self) -> usize {
        l16(&self.d, 4) as usize
    }
    pub fn prof(&self) -> u16 {
        l16(&self.d, 6)
    }
    pub fn poner_entradas(&mut self, n: usize) {
        e16(&mut self.d, 2, n as u16);
    }
    fn desp(i: usize) -> usize {
        TAM_ENCABEZADO_EXTENT + i * TAM_ENTRADA_EXTENT
    }
    pub fn clave(&self, i: usize) -> u32 {
        l32(&self.d, Self::desp(i))
    }
    pub fn hijo(&self, i: usize) -> u64 {
        let o = Self::desp(i);
        l32(&self.d, o + 4) as u64 | ((l16(&self.d, o + 8) as u64) << 32)
    }
    pub fn ext(&self, i: usize) -> Ext {
        let o = Self::desp(i);
        let crudo = l16(&self.d, o + 4) as u32;
        let (largo, sin_iniciar) = if crudo > MAX_LARGO_EXTENT { (crudo - MAX_LARGO_EXTENT, true) } else { (crudo, false) };
        Ext {
            lb: l32(&self.d, o),
            largo,
            pb: l32(&self.d, o + 8) as u64 | ((l16(&self.d, o + 6) as u64) << 32),
            sin_iniciar,
        }
    }
    pub fn poner_ext(&mut self, i: usize, e: &Ext) {
        let o = Self::desp(i);
        e32(&mut self.d, o, e.lb);
        let crudo = if e.sin_iniciar { e.largo + MAX_LARGO_EXTENT } else { e.largo };
        e16(&mut self.d, o + 4, crudo as u16);
        e16(&mut self.d, o + 6, (e.pb >> 32) as u16);
        e32(&mut self.d, o + 8, e.pb as u32);
    }
    pub fn poner_indice(&mut self, i: usize, clave: u32, hijo: u64) {
        let o = Self::desp(i);
        e32(&mut self.d, o, clave);
        e32(&mut self.d, o + 4, hijo as u32);
        e16(&mut self.d, o + 8, (hijo >> 32) as u16);
        e16(&mut self.d, o + 10, 0);
    }
    /// Abre un hueco en la posición `i` (hay que tener lugar).
    pub fn abrir_hueco(&mut self, i: usize) {
        let n = self.entradas();
        let ini = Self::desp(i);
        let fin = Self::desp(n);
        self.d.copy_within(ini..fin, ini + TAM_ENTRADA_EXTENT);
        self.poner_entradas(n + 1);
    }
    pub fn quitar(&mut self, i: usize) {
        let n = self.entradas();
        let ini = Self::desp(i + 1);
        let fin = Self::desp(n);
        self.d.copy_within(ini..fin, Self::desp(i));
        for x in &mut self.d[Self::desp(n - 1)..Self::desp(n)] {
            *x = 0;
        }
        self.poner_entradas(n - 1);
    }
    fn buscar_indice(&self, lb: u32) -> usize {
        let mut r = 0;
        for i in 0..self.entradas() {
            if self.clave(i) <= lb {
                r = i;
            } else {
                break;
            }
        }
        r
    }
    fn buscar_hoja(&self, lb: u32) -> usize {
        let mut r = SIN_POS;
        for i in 0..self.entradas() {
            if self.clave(i) <= lb {
                r = i;
            } else {
                break;
            }
        }
        r
    }
}

pub(crate) struct Camino {
    pub nodos: Vec<NodoExt>,
    pub pos: Vec<usize>,
}

impl<B: AparatoBloques> Volumen<B> {
    fn ext_max_nodo(&self) -> usize {
        (self.tb - TAM_ENCABEZADO_EXTENT) / TAM_ENTRADA_EXTENT
    }

    /// Ajusta `i_blocks` de un nodo en `delta` bloques del volumen.
    pub(crate) fn ajustar_bloques(&self, ino: &mut Inodo, delta: i64) {
        let enorme = self.r.enorme && ino.tiene_bandera(FLAG_ENORME);
        let unidad = if enorme { 1 } else { (self.tb / 512) as i64 };
        let actual = ino.bloques_crudo(self.r.enorme) as i64;
        let nuevo = (actual + delta * unidad).max(0) as u64;
        ino.poner_bloques_crudo(nuevo, self.r.enorme);
    }

    /// Bloques del volumen que ocupa un nodo (datos más metadatos de mapa).
    pub(crate) fn bloques_del_nodo(&self, ino: &Inodo) -> u64 {
        let enorme = self.r.enorme && ino.tiene_bandera(FLAG_ENORME);
        let crudo = ino.bloques_crudo(self.r.enorme);
        if enorme { crudo } else { crudo / (self.tb / 512) as u64 }
    }

    /// Deja la raíz de un nodo como un árbol vacío.
    pub(crate) fn ext_iniciar_raiz(&self, ino: &mut Inodo) {
        let b = ino.bloque_mut();
        for x in b.iter_mut() {
            *x = 0;
        }
        e16(b, 0, MAGIA_EXTENTS);
        e16(b, 2, 0);
        e16(b, 4, 4);
        e16(b, 6, 0);
        e32(b, 8, 0);
    }

    fn ext_raiz(&mut self, ino: &Inodo) -> R<NodoExt> {
        let d = ino.bloque().to_vec();
        if l16(&d, 0) != MAGIA_EXTENTS {
            return Err(self.dano("encabezado de extents del nodo: firma", ino.num as u64, MAGIA_EXTENTS as u64, l16(&d, 0) as u64));
        }
        let n = l16(&d, 2) as usize;
        let m = l16(&d, 4) as usize;
        if m > 4 || n > m {
            return Err(self.dano("encabezado de extents del nodo: entradas", ino.num as u64, m as u64, n as u64));
        }
        if l16(&d, 6) > 5 {
            return Err(self.dano("encabezado de extents del nodo: profundidad", ino.num as u64, 5, l16(&d, 6) as u64));
        }
        Ok(NodoExt { bloque: None, d })
    }

    fn ext_leer_nodo(&mut self, ino: &Inodo, bloque: u64, prof: u16) -> R<NodoExt> {
        self.validar_rango(bloque, 1, "bloque de un nodo del árbol de extents fuera del volumen o sobre el sistema")?;
        let d = self.meta(bloque)?;
        if l16(&d, 0) != MAGIA_EXTENTS {
            return Err(self.dano("bloque de extents: firma", bloque, MAGIA_EXTENTS as u64, l16(&d, 0) as u64));
        }
        let n = l16(&d, 2) as usize;
        let m = l16(&d, 4) as usize;
        if m > self.ext_max_nodo() || n > m {
            return Err(self.dano("bloque de extents: entradas", bloque, m as u64, n as u64));
        }
        if l16(&d, 6) != prof {
            return Err(self.dano("bloque de extents: profundidad", bloque, prof as u64, l16(&d, 6) as u64));
        }
        if self.r.csum {
            let cola = TAM_ENCABEZADO_EXTENT + m * TAM_ENTRADA_EXTENT;
            if cola + 4 > self.tb {
                return Err(self.dano("bloque de extents: sin lugar para la suma", bloque, self.tb as u64, (cola + 4) as u64));
            }
            let s = self.semilla_inodo(ino.num, ino.generacion());
            let calc = self.crc_meta(bloque, s, cola);
            let hall = l32(&d, cola);
            if calc != hall {
                return Err(self.dano("suma del bloque de extents", bloque, calc as u64, hall as u64));
            }
        }
        Ok(NodoExt { bloque: Some(bloque), d })
    }

    /// Escribe un nodo del árbol: la raíz va al nodo en memoria; un bloque, a
    /// la transacción con su suma.
    pub(crate) fn ext_guardar(&mut self, ino: &mut Inodo, nodo: &NodoExt) -> R<()> {
        match nodo.bloque {
            None => {
                ino.bloque_mut().copy_from_slice(&nodo.d);
                Ok(())
            }
            Some(b) => {
                let mut d = nodo.d.clone();
                if self.r.csum {
                    let m = l16(&d, 4) as usize;
                    let cola = TAM_ENCABEZADO_EXTENT + m * TAM_ENTRADA_EXTENT;
                    let s = self.semilla_inodo(ino.num, ino.generacion());
                    let c = crc32c(s, &d[..cola]);
                    e32(&mut d, cola, c);
                }
                self.poner_meta(b, d);
                Ok(())
            }
        }
    }

    fn ext_camino(&mut self, ino: &Inodo, lb: u32) -> R<Camino> {
        let raiz = self.ext_raiz(ino)?;
        let mut prof = raiz.prof();
        let mut nodos = vec![raiz];
        let mut pos = Vec::new();
        while prof > 0 {
            let actual = nodos.last().unwrap();
            if actual.entradas() == 0 {
                let b = actual.bloque.unwrap_or(ino.num as u64);
                return Err(self.dano("nodo índice de extents sin entradas", b, 1, 0));
            }
            let i = actual.buscar_indice(lb);
            let hijo = actual.hijo(i);
            pos.push(i);
            prof -= 1;
            let n = self.ext_leer_nodo(ino, hijo, prof)?;
            nodos.push(n);
        }
        let hoja = nodos.last().unwrap();
        pos.push(hoja.buscar_hoja(lb));
        Ok(Camino { nodos, pos })
    }

    /// El camino hasta la última entrada del árbol.
    fn ext_camino_final(&mut self, ino: &mut Inodo) -> R<Camino> {
        let raiz = self.ext_raiz(ino)?;
        if raiz.entradas() == 0 && raiz.prof() > 0 {
            let mut r = raiz;
            e16(&mut r.d, 6, 0);
            ino.bloque_mut().copy_from_slice(&r.d);
            return Ok(Camino { nodos: vec![r], pos: vec![SIN_POS] });
        }
        let mut prof = raiz.prof();
        let mut nodos = vec![raiz];
        let mut pos = Vec::new();
        while prof > 0 {
            let actual = nodos.last().unwrap();
            if actual.entradas() == 0 {
                break;
            }
            let i = actual.entradas() - 1;
            let hijo = actual.hijo(i);
            pos.push(i);
            prof -= 1;
            let n = self.ext_leer_nodo(ino, hijo, prof)?;
            nodos.push(n);
        }
        let ultimo = nodos.last().unwrap();
        let p = if ultimo.entradas() == 0 { SIN_POS } else { ultimo.entradas() - 1 };
        pos.push(p);
        Ok(Camino { nodos, pos })
    }

    /// Qué hay en el bloque lógico `lb` (y hasta `max` bloques seguidos).
    pub(crate) fn ext_mapear(&mut self, ino: &Inodo, lb: u64, max: u64) -> R<Mapeo> {
        if lb >= (1u64 << 32) {
            return Ok(Mapeo::Hueco { hasta: u64::MAX });
        }
        let camino = self.ext_camino(ino, lb as u32)?;
        let nivel = camino.nodos.len() - 1;
        let hoja = &camino.nodos[nivel];
        let p = camino.pos[nivel];
        let n = hoja.entradas();
        if p != SIN_POS {
            let e = hoja.ext(p);
            if e.largo == 0 {
                return Err(self.dano("extent de largo cero", ino.num as u64, 1, 0));
            }
            if lb < e.fin() {
                let desde = lb - e.lb as u64;
                let cantidad = (e.largo as u64 - desde).min(max.max(1));
                let fisico = e.pb + desde;
                self.validar_rango(fisico, cantidad, "extent fuera del volumen o sobre el sistema")?;
                return Ok(Mapeo::Mapeado { fisico, cantidad, sin_iniciar: e.sin_iniciar });
            }
        }
        // Hueco: hasta dónde.
        let siguiente = if p == SIN_POS { 0 } else { p + 1 };
        if siguiente < n {
            let k = hoja.ext(siguiente).lb as u64;
            return Ok(Mapeo::Hueco { hasta: k.max(lb + 1) });
        }
        for k in (0..nivel).rev() {
            let padre = &camino.nodos[k];
            if camino.pos[k] + 1 < padre.entradas() {
                let c = padre.clave(camino.pos[k] + 1) as u64;
                return Ok(Mapeo::Hueco { hasta: c.max(lb + 1) });
            }
        }
        Ok(Mapeo::Hueco { hasta: u64::MAX })
    }

    fn ext_nodo_nuevo(&mut self, ino: &mut Inodo, meta: u64, prof: u16) -> R<NodoExt> {
        let (b, _) = self.asignar_bloques(meta, 1)?;
        self.ajustar_bloques(ino, 1);
        let mut d = vec![0u8; self.tb];
        e16(&mut d, 0, MAGIA_EXTENTS);
        e16(&mut d, 2, 0);
        e16(&mut d, 4, self.ext_max_nodo() as u16);
        e16(&mut d, 6, prof);
        Ok(NodoExt { bloque: Some(b), d })
    }

    /// Una meta para asignar un bloque cerca de lo que ya tiene el nodo.
    fn ext_meta(&self, camino: &Camino) -> u64 {
        for n in camino.nodos.iter().rev() {
            if let Some(b) = n.bloque {
                return b;
            }
        }
        let hoja = camino.nodos.last().unwrap();
        if hoja.entradas() > 0 && hoja.prof() == 0 {
            return hoja.ext(0).pb;
        }
        0
    }

    fn ext_corregir_claves(&mut self, ino: &mut Inodo, camino: &mut Camino, lb: u32) -> R<()> {
        let nivel = camino.nodos.len() - 1;
        for k in (0..nivel).rev() {
            let i = camino.pos[k];
            if camino.nodos[k].clave(i) > lb {
                let hijo = camino.nodos[k].hijo(i);
                camino.nodos[k].poner_indice(i, lb, hijo);
                let copia = camino.nodos[k].clone();
                self.ext_guardar(ino, &copia)?;
            } else {
                break;
            }
            if i != 0 {
                break;
            }
        }
        Ok(())
    }

    fn ext_crecer(&mut self, ino: &mut Inodo, camino: &Camino) -> R<()> {
        let raiz = &camino.nodos[0];
        let meta = self.ext_meta(camino);
        let mut nuevo = self.ext_nodo_nuevo(ino, meta, raiz.prof())?;
        let n = raiz.entradas();
        let ini = NodoExt::desp(0);
        let fin = NodoExt::desp(n);
        nuevo.d[ini..fin].copy_from_slice(&raiz.d[ini..fin]);
        nuevo.poner_entradas(n);
        let primera = if raiz.prof() == 0 { raiz.ext(0).lb } else { raiz.clave(0) };
        let bloque = nuevo.bloque.unwrap();
        self.ext_guardar(ino, &nuevo)?;
        let mut r = raiz.clone();
        for x in &mut r.d[ini..] {
            *x = 0;
        }
        e16(&mut r.d, 6, raiz.prof() + 1);
        r.poner_entradas(1);
        r.poner_indice(0, primera, bloque);
        self.ext_guardar(ino, &r)
    }

    fn ext_dividir(&mut self, ino: &mut Inodo, camino: &Camino, lb: u32) -> R<()> {
        let ultimo = camino.nodos.len() - 1;
        let lleno = |k: usize| camino.nodos[k].entradas() >= camino.nodos[k].maximo();
        let mut j = ultimo;
        while j > 0 && lleno(j - 1) {
            j -= 1;
        }
        if j == 0 {
            return self.ext_crecer(ino, camino);
        }
        let mut nodo = camino.nodos[j].clone();
        let n = nodo.entradas();
        let es_hoja = j == ultimo;
        let al_final = es_hoja
            && camino.pos[j] != SIN_POS
            && camino.pos[j] == n - 1
            && lb as u64 >= nodo.ext(n - 1).fin();
        let medio = if al_final { n } else { n / 2 };
        let clave_nueva = if medio < n {
            if es_hoja { nodo.ext(medio).lb } else { nodo.clave(medio) }
        } else {
            lb
        };
        let meta = nodo.bloque.unwrap_or(0);
        let mut nuevo = self.ext_nodo_nuevo(ino, meta, nodo.prof())?;
        let ini = NodoExt::desp(medio);
        let fin = NodoExt::desp(n);
        let largo = fin - ini;
        nuevo.d[NodoExt::desp(0)..NodoExt::desp(0) + largo].copy_from_slice(&nodo.d[ini..fin]);
        nuevo.poner_entradas(n - medio);
        for x in &mut nodo.d[ini..fin] {
            *x = 0;
        }
        nodo.poner_entradas(medio);
        self.ext_guardar(ino, &nuevo)?;
        self.ext_guardar(ino, &nodo)?;
        let mut padre = camino.nodos[j - 1].clone();
        let idx = camino.pos[j - 1] + 1;
        padre.abrir_hueco(idx);
        padre.poner_indice(idx, clave_nueva, nuevo.bloque.unwrap());
        self.ext_guardar(ino, &padre)
    }

    /// Agrega un extent nuevo al árbol (el rango lógico tiene que estar sin
    /// asignar). Se une con el vecino si es contiguo.
    pub(crate) fn ext_insertar(&mut self, ino: &mut Inodo, nuevo: Ext) -> R<()> {
        for _ in 0..24 {
            let mut camino = self.ext_camino(ino, nuevo.lb)?;
            let nivel = camino.nodos.len() - 1;
            let p = camino.pos[nivel];
            let n = camino.nodos[nivel].entradas();
            let tope = if nuevo.sin_iniciar { MAX_LARGO_EXTENT - 1 } else { MAX_LARGO_EXTENT };
            if p != SIN_POS {
                let e = camino.nodos[nivel].ext(p);
                if e.fin() > nuevo.lb as u64 {
                    return Err(self.dano("extent nuevo encima de otro", ino.num as u64, e.fin(), nuevo.lb as u64));
                }
                if e.sin_iniciar == nuevo.sin_iniciar
                    && e.fin() == nuevo.lb as u64
                    && e.pb + e.largo as u64 == nuevo.pb
                    && e.largo + nuevo.largo <= tope
                {
                    let mut e2 = e;
                    e2.largo += nuevo.largo;
                    camino.nodos[nivel].poner_ext(p, &e2);
                    let copia = camino.nodos[nivel].clone();
                    return self.ext_guardar(ino, &copia);
                }
            }
            let sig = if p == SIN_POS { 0 } else { p + 1 };
            if sig < n {
                let s = camino.nodos[nivel].ext(sig);
                if nuevo.fin() > s.lb as u64 {
                    return Err(self.dano("extent nuevo encima del siguiente", ino.num as u64, s.lb as u64, nuevo.fin()));
                }
                if s.sin_iniciar == nuevo.sin_iniciar
                    && nuevo.fin() == s.lb as u64
                    && nuevo.pb + nuevo.largo as u64 == s.pb
                    && s.largo + nuevo.largo <= tope
                {
                    let unido = Ext { lb: nuevo.lb, largo: s.largo + nuevo.largo, pb: nuevo.pb, sin_iniciar: s.sin_iniciar };
                    camino.nodos[nivel].poner_ext(sig, &unido);
                    let copia = camino.nodos[nivel].clone();
                    self.ext_guardar(ino, &copia)?;
                    if sig == 0 {
                        self.ext_corregir_claves(ino, &mut camino, nuevo.lb)?;
                    }
                    return Ok(());
                }
            }
            if n < camino.nodos[nivel].maximo() {
                camino.nodos[nivel].abrir_hueco(sig);
                camino.nodos[nivel].poner_ext(sig, &nuevo);
                let copia = camino.nodos[nivel].clone();
                self.ext_guardar(ino, &copia)?;
                if sig == 0 && nivel > 0 {
                    self.ext_corregir_claves(ino, &mut camino, nuevo.lb)?;
                }
                return Ok(());
            }
            self.ext_dividir(ino, &camino, nuevo.lb)?;
        }
        Err(self.dano("el árbol de extents no admite más entradas", ino.num as u64, 0, 0))
    }

    /// Quita del árbol un nodo vacío (que no es la raíz) y su entrada.
    fn ext_quitar_nodo_vacio(&mut self, ino: &mut Inodo, camino: &Camino) -> R<()> {
        let nivel = camino.nodos.len() - 1;
        let nodo = &camino.nodos[nivel];
        let b = nodo.bloque.unwrap_or(0);
        let mut padre = camino.nodos[nivel - 1].clone();
        let i = camino.pos[nivel - 1];
        padre.quitar(i);
        self.ext_guardar(ino, &padre)?;
        self.liberar_bloques(b, 1, true)?;
        self.ajustar_bloques(ino, -1);
        Ok(())
    }

    /// Libera todos los bloques del archivo desde el bloque lógico `desde`
    /// hasta el final. Se detiene cuando libró `presupuesto` bloques o más, o
    /// cuando la transacción ya es grande;
    /// devuelve `true` si terminó. Cada vuelta deja el árbol consistente.
    pub(crate) fn ext_truncar(&mut self, ino: &mut Inodo, desde: u64, presupuesto: &mut i64) -> R<bool> {
        loop {
            let mut camino = self.ext_camino_final(ino)?;
            let nivel = camino.nodos.len() - 1;
            let n = camino.nodos[nivel].entradas();
            if n == 0 {
                if nivel == 0 {
                    return Ok(true);
                }
                self.ext_quitar_nodo_vacio(ino, &camino)?;
                continue;
            }
            if camino.nodos[nivel].prof() != 0 {
                // Un nodo índice sin entradas por debajo: dañado.
                return Err(self.dano("nodo del árbol de extents sin hoja", camino.nodos[nivel].bloque.unwrap_or(0), 0, 1));
            }
            let e = camino.nodos[nivel].ext(n - 1);
            if e.fin() <= desde {
                self.ext_bajar_a_la_raiz(ino)?;
                return Ok(true);
            }
            self.validar_rango(e.pb, e.largo as u64, "extent por liberar fuera del volumen o sobre el sistema")?;
            let liberados;
            let meta = ino.datos_son_metadatos();
            if e.lb as u64 >= desde {
                self.liberar_bloques(e.pb, e.largo as u64, meta)?;
                liberados = e.largo as u64;
                camino.nodos[nivel].quitar(n - 1);
            } else {
                let conserva = (desde - e.lb as u64) as u32;
                self.liberar_bloques(e.pb + conserva as u64, (e.largo - conserva) as u64, meta)?;
                liberados = (e.largo - conserva) as u64;
                let mut e2 = e;
                e2.largo = conserva;
                camino.nodos[nivel].poner_ext(n - 1, &e2);
            }
            self.ajustar_bloques(ino, -(liberados as i64));
            let copia = camino.nodos[nivel].clone();
            self.ext_guardar(ino, &copia)?;
            *presupuesto -= liberados as i64;
            // Un archivo muy partido ensucia mucho por cada bloque que libera:
            // la tanda también acaba cuando la transacción ya es grande. No vale
            // para un directorio, que se achica en medio de otra operación (no
            // se puede confirmar a medias), ni para una reproducción.
            let llena = !self.uso_interno
                && !ino.es_directorio()
                && (self.sucios.len() >= self.umbral || self.revocados.len() >= self.umbral);
            if *presupuesto <= 0 || llena {
                return Ok(false);
            }
        }
    }

    /// Si lo que queda del mapa cabe en el propio nodo (hasta cuatro extents),
    /// el árbol baja a la raíz y sus bloques internos se liberan (como
    /// metadatos: se revocan). Así un archivo o directorio que se achica ocupa
    /// solo sus datos, como uno que nunca creció (E-098).
    fn ext_bajar_a_la_raiz(&mut self, ino: &mut Inodo) -> R<()> {
        let raiz = self.ext_raiz(ino)?;
        if raiz.prof() == 0 {
            return Ok(());
        }
        let lista = self.ext_listar(ino)?;
        if lista.len() > 4 {
            return Ok(());
        }
        let internos = self.ext_bloques_arbol(ino)?;
        self.ext_iniciar_raiz(ino);
        let mut nueva = self.ext_raiz(ino)?;
        for (i, e) in lista.iter().enumerate() {
            nueva.poner_ext(i, e);
        }
        nueva.poner_entradas(lista.len());
        self.ext_guardar(ino, &nueva)?;
        for b in internos {
            self.liberar_bloques(b, 1, true)?;
            self.ajustar_bloques(ino, -1);
        }
        Ok(())
    }

    /// Pasa a «inicializado» el rango `[a, b)` de un extent sin inicializar.
    pub(crate) fn ext_inicializar(&mut self, ino: &mut Inodo, a: u64, b: u64) -> R<()> {
        let mut camino = self.ext_camino(ino, a as u32)?;
        let nivel = camino.nodos.len() - 1;
        let p = camino.pos[nivel];
        if p == SIN_POS {
            return Err(self.dano("extent por inicializar no existe", ino.num as u64, a, 0));
        }
        let e = camino.nodos[nivel].ext(p);
        if !e.sin_iniciar || (e.lb as u64) > a || e.fin() < b {
            return Err(self.dano("extent por inicializar no cubre el rango", ino.num as u64, a, e.lb as u64));
        }
        let izq = (a - e.lb as u64) as u32;
        let med = (b - a) as u32;
        let der = (e.fin() - b) as u32;
        // La entrada existente queda con la primera de las partes.
        if izq > 0 {
            let mut e2 = e;
            e2.largo = izq;
            camino.nodos[nivel].poner_ext(p, &e2);
        } else {
            camino.nodos[nivel].poner_ext(p, &Ext { lb: a as u32, largo: med, pb: e.pb, sin_iniciar: false });
        }
        let copia = camino.nodos[nivel].clone();
        self.ext_guardar(ino, &copia)?;
        if izq > 0 {
            self.ext_insertar(ino, Ext { lb: a as u32, largo: med, pb: e.pb + izq as u64, sin_iniciar: false })?;
        }
        if der > 0 {
            self.ext_insertar(
                ino,
                Ext { lb: b as u32, largo: der, pb: e.pb + (izq + med) as u64, sin_iniciar: true },
            )?;
        }
        Ok(())
    }

    /// Todos los extents del árbol, en orden (para diagnóstico y pruebas).
    pub(crate) fn ext_listar(&mut self, ino: &Inodo) -> R<Vec<Ext>> {
        let raiz = self.ext_raiz(ino)?;
        let prof = raiz.prof();
        let mut salida = Vec::new();
        let mut pila: Vec<(NodoExt, usize)> = vec![(raiz, 0)];
        let mut nivel_actual = prof;
        while let Some((nodo, i)) = pila.pop() {
            if nodo.prof() == 0 {
                for k in 0..nodo.entradas() {
                    salida.push(nodo.ext(k));
                }
                nivel_actual = 0;
                continue;
            }
            if i < nodo.entradas() {
                let hijo = nodo.hijo(i);
                let p = nodo.prof();
                pila.push((nodo, i + 1));
                let h = self.ext_leer_nodo(ino, hijo, p - 1)?;
                pila.push((h, 0));
            }
        }
        let _ = nivel_actual;
        Ok(salida)
    }

    /// Los bloques que ocupan los nodos internos del árbol (la raíz está en el
    /// propio nodo y no cuenta).
    pub(crate) fn ext_bloques_arbol(&mut self, ino: &Inodo) -> R<Vec<u64>> {
        let raiz = self.ext_raiz(ino)?;
        let mut salida = Vec::new();
        let mut pila: Vec<NodoExt> = vec![raiz];
        while let Some(nodo) = pila.pop() {
            if nodo.prof() == 0 {
                continue;
            }
            for i in 0..nodo.entradas() {
                let hijo = nodo.hijo(i);
                let h = self.ext_leer_nodo(ino, hijo, nodo.prof() - 1)?;
                salida.push(hijo);
                pila.push(h);
            }
        }
        Ok(salida)
    }

    /// Profundidad del árbol de extents (0 si cabe en el nodo).
    pub(crate) fn ext_profundidad(&mut self, ino: &Inodo) -> R<u16> {
        Ok(self.ext_raiz(ino)?.prof())
    }

    /// Un error propio para el que llama cuando algo no puede ser.
    pub(crate) fn error_interno(&mut self, texto: &'static str, numero: u64) -> ErrorArchivos {
        self.dano(texto, numero, 0, 0)
    }
}
