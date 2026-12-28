//! Árboles B de Btrfs: lectura y comprobación de bloques, caché, búsqueda,
//! recorrido, y modificación con copia al escribir (CoW): insertar, borrar,
//! cambiar de tamaño, dividir hojas y nodos, hacer crecer y encoger la raíz.
//!
//! Un bloque se modifica en su lugar solo si se creó en la transacción
//! abierta (`sucios`); cualquier otro se copia antes a un bloque nuevo, de
//! modo que lo confirmado antes nunca se toca.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::formato::*;
use crate::referencias::Backref;
use crate::{AparatoBloques, ErrorArchivos, ErrorBloques, R, Volumen, CACHE_LIMPIOS};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Paso {
    pub bytenr: u64,
    pub slot: usize,
}

/// El camino desde la raíz hasta una hoja (o hasta un nivel): `pasos[n]` es
/// el bloque del nivel `n` y la posición elegida en él.
#[derive(Clone, Debug)]
pub(crate) struct Camino {
    pub pasos: Vec<Paso>,
}

// ---------------------------------------------------------------------------
// Operaciones sobre un bloque en memoria
// ---------------------------------------------------------------------------

/// Primer ítem con clave mayor o igual; y si es igual.
pub(crate) fn buscar_en_hoja(b: &[u8], clave: &Clave) -> (usize, bool) {
    let (mut bajo, mut alto) = (0usize, cab_items(b));
    while bajo < alto {
        let medio = (bajo + alto) / 2;
        let k = hoja_clave(b, medio);
        if k < *clave {
            bajo = medio + 1;
        } else {
            alto = medio;
        }
    }
    let exacto = bajo < cab_items(b) && hoja_clave(b, bajo) == *clave;
    (bajo, exacto)
}

/// Último puntero con clave menor o igual (0 si ninguno lo es).
pub(crate) fn buscar_en_nodo(b: &[u8], clave: &Clave) -> usize {
    let (mut bajo, mut alto) = (0usize, cab_items(b));
    while bajo < alto {
        let medio = (bajo + alto) / 2;
        if nodo_clave(b, medio) <= *clave {
            bajo = medio + 1;
        } else {
            alto = medio;
        }
    }
    bajo.saturating_sub(1)
}

pub(crate) fn datos_hoja(nodo: usize) -> usize {
    nodo - CABECERA
}

/// Bytes libres de una hoja.
pub(crate) fn libre_hoja(b: &[u8], nodo: usize) -> usize {
    let n = cab_items(b);
    let bajo = if n == 0 { datos_hoja(nodo) } else { hoja_desp(b, n - 1) };
    bajo.saturating_sub(n * ITEM)
}

fn poner_item_cab(b: &mut [u8], i: usize, clave: &Clave, desp: usize, tam: usize) {
    let o = CABECERA + i * ITEM;
    clave.escribir(b, o);
    poner_u32(b, o + CLAVE, desp as u32);
    poner_u32(b, o + CLAVE + 4, tam as u32);
}

fn poner_desp(b: &mut [u8], i: usize, desp: usize) {
    poner_u32(b, CABECERA + i * ITEM + CLAVE, desp as u32);
}

/// Inserta un ítem en la posición `slot` (debe haber lugar).
pub(crate) fn hoja_insertar(b: &mut [u8], nodo: usize, slot: usize, clave: &Clave, datos: &[u8]) {
    let n = cab_items(b);
    let fin = if slot == 0 { datos_hoja(nodo) } else { hoja_desp(b, slot - 1) };
    let bajo = if n == 0 { datos_hoja(nodo) } else { hoja_desp(b, n - 1) };
    let s = datos.len();
    if s > 0 && bajo < fin {
        b.copy_within(CABECERA + bajo..CABECERA + fin, CABECERA + bajo - s);
    }
    for i in slot..n {
        let d = hoja_desp(b, i);
        poner_desp(b, i, d - s);
    }
    b.copy_within(CABECERA + slot * ITEM..CABECERA + n * ITEM, CABECERA + (slot + 1) * ITEM);
    poner_item_cab(b, slot, clave, fin - s, s);
    b[CABECERA + fin - s..CABECERA + fin].copy_from_slice(datos);
    poner_items(b, n + 1);
}

/// Quita el ítem `slot`.
pub(crate) fn hoja_borrar(b: &mut [u8], slot: usize) {
    let n = cab_items(b);
    let s = hoja_tam(b, slot);
    let d = hoja_desp(b, slot);
    let bajo = hoja_desp(b, n - 1);
    if s > 0 && bajo < d {
        b.copy_within(CABECERA + bajo..CABECERA + d, CABECERA + bajo + s);
    }
    for i in slot + 1..n {
        let x = hoja_desp(b, i);
        poner_desp(b, i, x + s);
    }
    b.copy_within(CABECERA + (slot + 1) * ITEM..CABECERA + n * ITEM, CABECERA + slot * ITEM);
    poner_items(b, n - 1);
}

/// Cambia los datos del ítem `slot` por `nuevo` (de cualquier largo; si
/// crece, debe haber lugar).
pub(crate) fn hoja_reemplazar(b: &mut [u8], slot: usize, nuevo: &[u8]) {
    let n = cab_items(b);
    let viejo = hoja_tam(b, slot);
    let d = hoja_desp(b, slot);
    let fin = d + viejo;
    let bajo = hoja_desp(b, n - 1);
    let diff = nuevo.len() as isize - viejo as isize;
    if diff != 0 {
        if bajo < d {
            let destino = (CABECERA as isize + bajo as isize - diff) as usize;
            b.copy_within(CABECERA + bajo..CABECERA + d, destino);
        }
        for i in slot + 1..n {
            let x = hoja_desp(b, i) as isize;
            poner_desp(b, i, (x - diff) as usize);
        }
    }
    let nuevo_d = fin - nuevo.len();
    let o = CABECERA + slot * ITEM;
    poner_u32(b, o + CLAVE, nuevo_d as u32);
    poner_u32(b, o + CLAVE + 4, nuevo.len() as u32);
    b[CABECERA + nuevo_d..CABECERA + fin].copy_from_slice(nuevo);
}

/// Reescribe una hoja entera con estos ítems (que deben caber).
pub(crate) fn hoja_escribir(b: &mut [u8], nodo: usize, items: &[(Clave, Vec<u8>)]) {
    let mut fin = datos_hoja(nodo);
    for (i, (k, d)) in items.iter().enumerate() {
        poner_item_cab(b, i, k, fin - d.len(), d.len());
        b[CABECERA + fin - d.len()..CABECERA + fin].copy_from_slice(d);
        fin -= d.len();
    }
    poner_items(b, items.len());
    // Lo que quedó entre los ítems y los datos se limpia.
    let desde = CABECERA + items.len() * ITEM;
    let hasta = CABECERA + fin;
    if desde < hasta {
        b[desde..hasta].fill(0);
    }
}

pub(crate) fn hoja_items(b: &[u8]) -> Vec<(Clave, Vec<u8>)> {
    (0..cab_items(b)).map(|i| (hoja_clave(b, i), hoja_datos(b, i).to_vec())).collect()
}

pub(crate) fn nodo_insertar(b: &mut [u8], slot: usize, clave: &Clave, ptr: u64, generacion_esperada: u64) {
    let n = cab_items(b);
    b.copy_within(CABECERA + slot * PUNTERO..CABECERA + n * PUNTERO, CABECERA + (slot + 1) * PUNTERO);
    poner_nodo_ptr(b, slot, clave, ptr, generacion_esperada);
    poner_items(b, n + 1);
}

pub(crate) fn nodo_borrar(b: &mut [u8], slot: usize) {
    let n = cab_items(b);
    b.copy_within(CABECERA + (slot + 1) * PUNTERO..CABECERA + n * PUNTERO, CABECERA + slot * PUNTERO);
    poner_items(b, n - 1);
}

/// Primera clave de un bloque (la mínima si está vacío).
pub(crate) fn primera_clave(b: &[u8]) -> Clave {
    if cab_items(b) == 0 {
        Clave::MINIMA
    } else if cab_nivel(b) == 0 {
        hoja_clave(b, 0)
    } else {
        nodo_clave(b, 0)
    }
}

impl<B: AparatoBloques> Volumen<B> {
    pub(crate) fn max_punteros(&self) -> usize {
        (self.nodo - CABECERA) / PUNTERO
    }

    /// Lo más que puede medir un ítem.
    pub(crate) fn max_item(&self) -> usize {
        self.nodo - CABECERA - ITEM
    }

    // -----------------------------------------------------------------------
    // Bloques y caché
    // -----------------------------------------------------------------------

    fn verificar_bloque(&self, b: &[u8], bytenr: u64, nivel: Option<u8>, generacion_esperada: Option<u64>) -> Result<(), String> {
        let n = self.suma.tamano();
        let calc = self.suma.calcular(&b[32..]);
        if calc[..n] != b[..n] {
            return Err(format!(
                "la suma {} no coincide (guardada {:02x?}, calculada {:02x?})",
                self.suma.nombre(),
                &b[..n],
                &calc[..n]
            ));
        }
        if cab_bytenr(b) != bytenr {
            return Err(format!("la cabecera dice estar en {:#x}", cab_bytenr(b)));
        }
        if uuid_en(b, cab::FSID) != self.fsid_bloques {
            return Err(format!("el fsid de la cabecera {:02x?} no es el del volumen", uuid_en(b, cab::FSID)));
        }
        let nv = cab_nivel(b);
        if let Some(esperado) = nivel {
            if nv != esperado {
                return Err(format!("nivel {} y se esperaba {}", nv, esperado));
            }
        }
        if nv >= NIVELES_MAXIMOS {
            return Err(format!("nivel {} imposible", nv));
        }
        if let Some(g) = generacion_esperada {
            if cab_generacion(b) != g {
                return Err(format!("generación {} y el padre espera {}", cab_generacion(b), g));
            }
        }
        let items = cab_items(b);
        let datos = self.nodo - CABECERA;
        if nv == 0 {
            if items * ITEM > datos {
                return Err(format!("hoja con {} ítems: no caben", items));
            }
            let mut anterior: Option<Clave> = None;
            let mut fin_esperado = datos;
            for i in 0..items {
                let d = hoja_desp(b, i);
                let t = hoja_tam(b, i);
                if d + t > datos || d < items * ITEM {
                    return Err(format!("el ítem {} ocupa [{}, {}) fuera de la zona de datos", i, d, d + t));
                }
                if d + t != fin_esperado {
                    return Err(format!("el ítem {} no está pegado al anterior ({} + {} ≠ {})", i, d, t, fin_esperado));
                }
                fin_esperado = d;
                let k = hoja_clave(b, i);
                if let Some(a) = anterior {
                    if k <= a {
                        return Err(format!("claves fuera de orden en el ítem {}: {:?} después de {:?}", i, k, a));
                    }
                }
                anterior = Some(k);
            }
        } else {
            if items == 0 || items * PUNTERO > datos {
                return Err(format!("nodo con {} punteros", items));
            }
            let mut anterior: Option<Clave> = None;
            for i in 0..items {
                let k = nodo_clave(b, i);
                if let Some(a) = anterior {
                    if k <= a {
                        return Err(format!("claves fuera de orden en el puntero {}", i));
                    }
                }
                anterior = Some(k);
            }
        }
        Ok(())
    }

    fn guardar_cache(&mut self, bytenr: u64, b: Rc<Vec<u8>>) {
        self.cache.insert(bytenr, b);
        self.orden_cache.push_back(bytenr);
        while self.cache.len() > CACHE_LIMPIOS + self.sucios.len() {
            match self.orden_cache.pop_front() {
                Some(x) => {
                    if !self.sucios.contains(&x) {
                        self.cache.remove(&x);
                    }
                }
                None => break,
            }
        }
        if self.orden_cache.len() > 4 * (CACHE_LIMPIOS + self.sucios.len()) {
            let cache = &self.cache;
            self.orden_cache.retain(|x| cache.contains_key(x));
        }
    }

    /// Un bloque de árbol, comprobado: suma, posición, fsid, nivel y
    /// generación esperados. Si una copia está mal se prueba la siguiente.
    pub(crate) fn bloque(&mut self, bytenr: u64, nivel: Option<u8>, generacion_esperada: Option<u64>) -> R<Rc<Vec<u8>>> {
        if let Some(b) = self.cache.get(&bytenr) {
            if let Some(n) = nivel {
                if cab_nivel(b) != n {
                    let encontrado = cab_nivel(b);
                    return Err(self.danado(
                        "bloque de árbol con un nivel distinto del esperado",
                        bytenr,
                        format!("el bloque en {:#x} tiene nivel {} y se esperaba {}", bytenr, encontrado, n),
                    ));
                }
            }
            return Ok(b.clone());
        }
        if bytenr == 0 || bytenr % self.sector != 0 {
            return Err(self.danado(
                "puntero a un bloque de árbol inválido",
                bytenr,
                format!("dirección {:#x} no alineada al sector de {} bytes", bytenr, self.sector),
            ));
        }
        let copias = self.copias_de(bytenr);
        let mut motivos: Vec<String> = Vec::new();
        for copia in 0..copias {
            let mut buf = vec![0u8; self.nodo];
            match self.leer_logico_copia(bytenr, &mut buf, copia) {
                Ok(_) => {}
                // No es un fallo del aparato: se repite entero cuando llegue.
                Err(ErrorArchivos::Bloques(ErrorBloques::Pendiente)) => return Err(ErrorBloques::Pendiente.into()),
                Err(ErrorArchivos::Bloques(e)) => {
                    motivos.push(format!("copia {}: el aparato falló al leer ({:?})", copia, e));
                    continue;
                }
                Err(e) => return Err(e),
            }
            match self.verificar_bloque(&buf, bytenr, nivel, generacion_esperada) {
                Ok(()) => {
                    if !motivos.is_empty() {
                        let aviso = format!(
                            "bloque de árbol en {:#x}: {}; se usó la copia {}, que está bien",
                            bytenr,
                            motivos.join("; "),
                            copia
                        );
                        self.avisar(aviso);
                    }
                    let rc = Rc::new(buf);
                    self.guardar_cache(bytenr, rc.clone());
                    return Ok(rc);
                }
                Err(m) => motivos.push(format!("copia {}: {}", copia, m)),
            }
        }
        Err(self.danado("bloque de árbol dañado", bytenr, format!("bloque en {:#x}: {}", bytenr, motivos.join("; "))))
    }

    pub(crate) fn avisar(&mut self, aviso: String) {
        if self.avisos.len() < 64 {
            self.avisos.push(aviso);
        }
    }

    /// Un bloque sucio (creado en esta transacción) para modificarlo.
    pub(crate) fn bloque_mut(&mut self, bytenr: u64) -> R<&mut Vec<u8>> {
        if !self.sucios.contains(&bytenr) {
            return Err(ErrorArchivos::Corrupto { texto: "se quiso modificar un bloque que no es de esta transacción", numero: bytenr });
        }
        match self.cache.get_mut(&bytenr) {
            Some(rc) => Ok(Rc::make_mut(rc)),
            None => Err(ErrorArchivos::Corrupto { texto: "bloque sucio fuera de la memoria", numero: bytenr }),
        }
    }

    pub(crate) fn guardar_sucio(&mut self, bytenr: u64, b: Vec<u8>) {
        self.sucios.insert(bytenr);
        self.cache.insert(bytenr, Rc::new(b));
    }

    // -----------------------------------------------------------------------
    // Búsqueda y recorrido
    // -----------------------------------------------------------------------

    pub(crate) fn raiz_de(&self, id: u64) -> R<(u64, u8)> {
        match self.raices.get(&id) {
            Some(r) => Ok((r.bytenr, r.nivel)),
            None => Err(ErrorArchivos::Corrupto { texto: "árbol que no existe en el volumen", numero: id }),
        }
    }

    /// Busca `clave` bajando hasta el nivel `hasta` (0 = hoja). Con
    /// `modificar`, cada bloque del camino queda copiado y listo para
    /// cambiarse. Devuelve el camino y si la hoja tiene la clave exacta.
    pub(crate) fn buscar_hasta(&mut self, raiz_id: u64, clave: &Clave, modificar: bool, hasta: u8) -> R<(Camino, bool)> {
        if modificar {
            self.comprobar_escritura()?;
            self.empezar()?;
        }
        let (mut bytenr, nivel_raiz) = self.raiz_de(raiz_id)?;
        if modificar {
            bytenr = self.cow(raiz_id, None, bytenr, nivel_raiz, None)?;
        }
        let mut pasos = vec![Paso::default(); nivel_raiz as usize + 1];
        let mut nivel = nivel_raiz;
        let mut generacion_esperada: Option<u64> = None;
        loop {
            let b = self.bloque(bytenr, Some(nivel), generacion_esperada)?;
            if nivel == 0 {
                let (s, e) = buscar_en_hoja(&b, clave);
                pasos[0] = Paso { bytenr, slot: s };
                return Ok((Camino { pasos }, e));
            }
            let s = buscar_en_nodo(&b, clave);
            pasos[nivel as usize] = Paso { bytenr, slot: s };
            if nivel == hasta {
                return Ok((Camino { pasos }, false));
            }
            let hijo = nodo_ptr(&b, s);
            let g = nodo_gen(&b, s);
            drop(b);
            if modificar {
                bytenr = self.cow(raiz_id, Some((bytenr, s)), hijo, nivel - 1, Some(g))?;
                generacion_esperada = None;
            } else {
                bytenr = hijo;
                generacion_esperada = Some(g);
            }
            nivel -= 1;
        }
    }

    pub(crate) fn buscar(&mut self, raiz_id: u64, clave: &Clave, modificar: bool) -> R<(Camino, bool)> {
        self.buscar_hasta(raiz_id, clave, modificar, 0)
    }

    /// Pasa a la primera posición de la hoja siguiente. `false` si no hay.
    pub(crate) fn siguiente_hoja(&mut self, c: &mut Camino) -> R<bool> {
        let tope = c.pasos.len() - 1;
        let mut nivel = 1;
        while nivel <= tope {
            let b = self.bloque(c.pasos[nivel].bytenr, Some(nivel as u8), None)?;
            if c.pasos[nivel].slot + 1 < cab_items(&b) {
                c.pasos[nivel].slot += 1;
                let mut hijo = nodo_ptr(&b, c.pasos[nivel].slot);
                let mut g = nodo_gen(&b, c.pasos[nivel].slot);
                drop(b);
                let mut l = nivel;
                while l > 0 {
                    l -= 1;
                    let hb = self.bloque(hijo, Some(l as u8), Some(g))?;
                    c.pasos[l] = Paso { bytenr: hijo, slot: 0 };
                    if l > 0 {
                        hijo = nodo_ptr(&hb, 0);
                        g = nodo_gen(&hb, 0);
                    }
                }
                return Ok(true);
            }
            nivel += 1;
        }
        Ok(false)
    }

    /// Pasa a la hoja anterior, con la posición después de su último ítem.
    /// `false` si no hay.
    pub(crate) fn hoja_anterior(&mut self, c: &mut Camino) -> R<bool> {
        let tope = c.pasos.len() - 1;
        let mut nivel = 1;
        while nivel <= tope {
            if c.pasos[nivel].slot > 0 {
                c.pasos[nivel].slot -= 1;
                let b = self.bloque(c.pasos[nivel].bytenr, Some(nivel as u8), None)?;
                let mut hijo = nodo_ptr(&b, c.pasos[nivel].slot);
                let mut g = nodo_gen(&b, c.pasos[nivel].slot);
                drop(b);
                let mut l = nivel;
                while l > 0 {
                    l -= 1;
                    let hb = self.bloque(hijo, Some(l as u8), Some(g))?;
                    let n = cab_items(&hb);
                    if l > 0 {
                        c.pasos[l] = Paso { bytenr: hijo, slot: n.saturating_sub(1) };
                        hijo = nodo_ptr(&hb, n.saturating_sub(1));
                        g = nodo_gen(&hb, n.saturating_sub(1));
                    } else {
                        c.pasos[l] = Paso { bytenr: hijo, slot: n };
                    }
                }
                return Ok(true);
            }
            nivel += 1;
        }
        Ok(false)
    }

    /// Recorre en orden los ítems con clave mayor o igual a `desde` hasta que
    /// `f` devuelva `false`.
    pub(crate) fn recorrer(&mut self, raiz: u64, desde: Clave, f: &mut dyn FnMut(&Clave, &[u8]) -> bool) -> R<()> {
        let (mut c, _) = self.buscar(raiz, &desde, false)?;
        loop {
            let hoja = self.bloque(c.pasos[0].bytenr, Some(0), None)?;
            let n = cab_items(&hoja);
            let mut s = c.pasos[0].slot;
            while s < n {
                let k = hoja_clave(&hoja, s);
                if !f(&k, hoja_datos(&hoja, s)) {
                    return Ok(());
                }
                s += 1;
            }
            drop(hoja);
            if !self.siguiente_hoja(&mut c)? {
                return Ok(());
            }
        }
    }

    /// Recorre hacia atrás los ítems con clave menor o igual a `desde`.
    pub(crate) fn recorrer_atras(&mut self, raiz: u64, desde: Clave, f: &mut dyn FnMut(&Clave, &[u8]) -> bool) -> R<()> {
        let (mut c, exacto) = self.buscar(raiz, &desde, false)?;
        let mut s: isize = c.pasos[0].slot as isize - if exacto { 0 } else { 1 };
        loop {
            let hoja = self.bloque(c.pasos[0].bytenr, Some(0), None)?;
            while s >= 0 {
                let i = s as usize;
                if i < cab_items(&hoja) {
                    let k = hoja_clave(&hoja, i);
                    if !f(&k, hoja_datos(&hoja, i)) {
                        return Ok(());
                    }
                }
                s -= 1;
            }
            drop(hoja);
            if !self.hoja_anterior(&mut c)? {
                return Ok(());
            }
            s = c.pasos[0].slot as isize - 1;
        }
    }

    /// Los datos del ítem con la clave exacta.
    pub(crate) fn item(&mut self, raiz: u64, clave: Clave) -> R<Option<Vec<u8>>> {
        let (c, exacto) = self.buscar(raiz, &clave, false)?;
        if !exacto {
            return Ok(None);
        }
        let hoja = self.bloque(c.pasos[0].bytenr, Some(0), None)?;
        Ok(Some(hoja_datos(&hoja, c.pasos[0].slot).to_vec()))
    }

    /// El último ítem con clave menor o igual.
    pub(crate) fn anterior_o_igual(&mut self, raiz: u64, clave: Clave) -> R<Option<(Clave, Vec<u8>)>> {
        let mut r = None;
        self.recorrer_atras(raiz, clave, &mut |k, d| {
            r = Some((*k, d.to_vec()));
            false
        })?;
        Ok(r)
    }

    /// El primer ítem con clave mayor o igual.
    pub(crate) fn siguiente_o_igual(&mut self, raiz: u64, clave: Clave) -> R<Option<(Clave, Vec<u8>)>> {
        let mut r = None;
        self.recorrer(raiz, clave, &mut |k, d| {
            r = Some((*k, d.to_vec()));
            false
        })?;
        Ok(r)
    }

    /// Las claves en `[desde, hasta]`.
    pub(crate) fn claves_entre(&mut self, raiz: u64, desde: Clave, hasta: Clave) -> R<Vec<Clave>> {
        let mut v = Vec::new();
        self.recorrer(raiz, desde, &mut |k, _| {
            if *k > hasta {
                return false;
            }
            v.push(*k);
            true
        })?;
        Ok(v)
    }

    // -----------------------------------------------------------------------
    // Copia al escribir
    // -----------------------------------------------------------------------

    /// Deja escribible el bloque `bytenr` del árbol `raiz_id`: si no es de esta
    /// transacción lo copia a un bloque nuevo, ajusta las referencias, cambia
    /// el puntero del padre (o la raíz) y suelta el viejo. Devuelve la
    /// dirección escribible.
    pub(crate) fn cow(&mut self, raiz_id: u64, padre: Option<(u64, usize)>, bytenr: u64, nivel: u8, generacion_esperada: Option<u64>) -> R<u64> {
        if self.sucios.contains(&bytenr) {
            return Ok(bytenr);
        }
        self.cambio_en_operacion = true;
        let viejo = self.bloque(bytenr, Some(nivel), generacion_esperada)?;
        let nuevo = self.asignar_bloque_arbol(raiz_id)?;
        let mut b: Vec<u8> = (*viejo).clone();
        poner_u64(&mut b, cab::BYTENR, nuevo);
        poner_u64(&mut b, cab::GENERACION, self.trans);
        poner_u64(&mut b, cab::DUENO, raiz_id);
        let banderas = cab_banderas(&viejo) & 0x00FF_FFFF_FFFF_FFFF & !(CABECERA_ESCRITO | CABECERA_REUBICACION);
        poner_u64(&mut b, cab::BANDERAS, banderas | (REVISION_MIXTA << 56));
        self.actualizar_refs_cow(raiz_id, &viejo, &b, padre.is_none())?;
        drop(viejo);
        self.guardar_sucio(nuevo, b);
        self.ref_cambiar(nuevo, self.nodo as u64, true, nivel, Backref::Arbol(raiz_id), 1, true);
        self.sumar_usado_raiz(raiz_id, self.nodo as i64);
        match padre {
            Some((p, slot)) => {
                let t = self.trans;
                let pb = self.bloque_mut(p)?;
                let k = nodo_clave(pb, slot);
                poner_nodo_ptr(pb, slot, &k, nuevo, t);
            }
            None => {
                if let Some(r) = self.raices.get_mut(&raiz_id) {
                    r.bytenr = nuevo;
                    r.sucia = true;
                }
            }
        }
        self.ref_cambiar(bytenr, self.nodo as u64, true, nivel, Backref::Arbol(raiz_id), -1, false);
        self.sumar_usado_raiz(raiz_id, -(self.nodo as i64));
        Ok(nuevo)
    }

    pub(crate) fn sumar_usado_raiz(&mut self, raiz_id: u64, delta: i64) {
        if let Some(r) = self.raices.get_mut(&raiz_id) {
            if r.item.len() >= raiz::TAMANO_VIEJO {
                let v = u64_en(&r.item, raiz::USADOS) as i64 + delta;
                poner_u64(&mut r.item, raiz::USADOS, v.max(0) as u64);
                r.sucia = true;
            }
        }
    }

    /// Un bloque nuevo y vacío del árbol, ya sucio y con su referencia.
    pub(crate) fn nuevo_bloque(&mut self, raiz_id: u64, nivel: u8) -> R<u64> {
        self.cambio_en_operacion = true;
        let bytenr = self.asignar_bloque_arbol(raiz_id)?;
        let mut b = vec![0u8; self.nodo];
        b[cab::FSID..cab::FSID + 16].copy_from_slice(&self.fsid_bloques);
        poner_u64(&mut b, cab::BYTENR, bytenr);
        poner_u64(&mut b, cab::BANDERAS, REVISION_MIXTA << 56);
        b[cab::UUID_CHUNKS..cab::UUID_CHUNKS + 16].copy_from_slice(&self.uuid_chunks);
        poner_u64(&mut b, cab::GENERACION, self.trans);
        poner_u64(&mut b, cab::DUENO, raiz_id);
        b[cab::NIVEL] = nivel;
        self.guardar_sucio(bytenr, b);
        self.ref_cambiar(bytenr, self.nodo as u64, true, nivel, Backref::Arbol(raiz_id), 1, true);
        self.sumar_usado_raiz(raiz_id, self.nodo as i64);
        Ok(bytenr)
    }

    /// Suelta un bloque del árbol que ya no se usa (de esta transacción).
    pub(crate) fn soltar_bloque(&mut self, raiz_id: u64, bytenr: u64, nivel: u8) {
        self.cambio_en_operacion = true;
        if self.sucios.remove(&bytenr) {
            self.cache.remove(&bytenr);
        }
        self.ref_cambiar(bytenr, self.nodo as u64, true, nivel, Backref::Arbol(raiz_id), -1, false);
        self.sumar_usado_raiz(raiz_id, -(self.nodo as i64));
    }

    // -----------------------------------------------------------------------
    // Modificación
    // -----------------------------------------------------------------------

    fn arreglar_claves(&mut self, c: &Camino, desde: usize, clave: &Clave) -> R<()> {
        for l in desde..c.pasos.len() {
            let p = c.pasos[l];
            let b = self.bloque_mut(p.bytenr)?;
            let ptr = nodo_ptr(b, p.slot);
            let g = nodo_gen(b, p.slot);
            poner_nodo_ptr(b, p.slot, clave, ptr, g);
            if p.slot != 0 {
                break;
            }
        }
        Ok(())
    }

    /// Agrega un nivel arriba de la raíz.
    fn crecer_raiz(&mut self, raiz_id: u64) -> R<()> {
        let (vieja, nivel) = self.raiz_de(raiz_id)?;
        let vieja = self.cow(raiz_id, None, vieja, nivel, None)?;
        let k = primera_clave(&self.bloque(vieja, Some(nivel), None)?);
        let nueva = self.nuevo_bloque(raiz_id, nivel + 1)?;
        let t = self.trans;
        let b = self.bloque_mut(nueva)?;
        nodo_insertar(b, 0, &k, vieja, t);
        if let Some(r) = self.raices.get_mut(&raiz_id) {
            r.bytenr = nueva;
            r.nivel = nivel + 1;
            r.sucia = true;
        }
        Ok(())
    }

    /// Inserta el puntero a `ptr` (cuya primera clave es `clave`) en el nivel
    /// `nivel`, justo después del puntero que hoy cubre `clave`.
    fn insertar_ptr_por_clave(&mut self, raiz_id: u64, nivel: u8, clave: Clave, ptr: u64) -> R<()> {
        while self.raiz_de(raiz_id)?.1 < nivel {
            self.crecer_raiz(raiz_id)?;
        }
        let (c, _) = self.buscar_hasta(raiz_id, &clave, true, nivel)?;
        let slot = c.pasos[nivel as usize].slot + 1;
        self.insertar_ptr(raiz_id, &c, nivel as usize, slot, clave, ptr)
    }

    fn insertar_ptr(&mut self, raiz_id: u64, c: &Camino, nivel: usize, slot: usize, clave: Clave, ptr: u64) -> R<()> {
        let max = self.max_punteros();
        let t = self.trans;
        let bytenr = c.pasos[nivel].bytenr;
        let n = cab_items(self.bloque_mut(bytenr)?);
        if n < max {
            nodo_insertar(self.bloque_mut(bytenr)?, slot, &clave, ptr, t);
            if slot == 0 {
                self.arreglar_claves(c, nivel + 1, &clave)?;
            }
            return Ok(());
        }
        // Nodo lleno: la mitad de arriba va a un nodo nuevo.
        let medio = n / 2;
        let derecho = self.nuevo_bloque(raiz_id, nivel as u8)?;
        let mover: Vec<u8> = self.bloque_mut(bytenr)?[CABECERA + medio * PUNTERO..CABECERA + n * PUNTERO].to_vec();
        {
            let d = self.bloque_mut(derecho)?;
            d[CABECERA..CABECERA + mover.len()].copy_from_slice(&mover);
            poner_items(d, n - medio);
        }
        {
            let izq = self.bloque_mut(bytenr)?;
            izq[CABECERA + medio * PUNTERO..CABECERA + n * PUNTERO].fill(0);
            poner_items(izq, medio);
        }
        if slot <= medio {
            nodo_insertar(self.bloque_mut(bytenr)?, slot, &clave, ptr, t);
            if slot == 0 {
                self.arreglar_claves(c, nivel + 1, &clave)?;
            }
        } else {
            nodo_insertar(self.bloque_mut(derecho)?, slot - medio, &clave, ptr, t);
        }
        let k = nodo_clave(self.bloque_mut(derecho)?, 0);
        self.insertar_ptr_por_clave(raiz_id, nivel as u8 + 1, k, derecho)
    }

    /// Inserta un ítem nuevo. La clave no debe existir.
    pub(crate) fn insertar_item(&mut self, raiz_id: u64, clave: Clave, datos: &[u8]) -> R<()> {
        if datos.len() > self.max_item() {
            return Err(ErrorArchivos::Corrupto { texto: "ítem más grande que lo que cabe en una hoja", numero: datos.len() as u64 });
        }
        let (c, exacto) = self.buscar(raiz_id, &clave, true)?;
        if exacto {
            return Err(self.danado(
                "clave repetida",
                clave.objeto,
                format!("se quiso insertar {:?} en el árbol {} y ya existe", clave, raiz_id),
            ));
        }
        let hoja = c.pasos[0].bytenr;
        let slot = c.pasos[0].slot;
        let nodo = self.nodo;
        let libre = libre_hoja(self.bloque_mut(hoja)?, nodo);
        if libre >= datos.len() + ITEM {
            hoja_insertar(self.bloque_mut(hoja)?, nodo, slot, &clave, datos);
            if slot == 0 {
                self.arreglar_claves(&c, 1, &clave)?;
            }
            return Ok(());
        }
        self.dividir_hoja(raiz_id, &c, Some((slot, clave, datos)), None)
    }

    /// Reparte los ítems de la hoja del camino (con el ítem nuevo en su
    /// lugar, o el ítem `reemplazo` cambiado) en dos o más hojas.
    fn dividir_hoja(
        &mut self,
        raiz_id: u64,
        c: &Camino,
        nuevo: Option<(usize, Clave, &[u8])>,
        reemplazo: Option<(usize, &[u8])>,
    ) -> R<()> {
        let hoja = c.pasos[0].bytenr;
        let nodo = self.nodo;
        let mut items = hoja_items(self.bloque_mut(hoja)?);
        if let Some((slot, clave, datos)) = nuevo {
            items.insert(slot, (clave, datos.to_vec()));
        }
        if let Some((slot, datos)) = reemplazo {
            items[slot].1 = datos.to_vec();
        }
        let cap = datos_hoja(nodo);
        let tam = |it: &(Clave, Vec<u8>)| ITEM + it.1.len();
        let total: usize = items.iter().map(tam).sum();
        let mut mejor: Option<(usize, usize)> = None;
        let mut acum = 0usize;
        for s in 1..items.len() {
            acum += tam(&items[s - 1]);
            let izq = acum;
            let der = total - acum;
            if izq <= cap && der <= cap {
                let diff = izq.abs_diff(der);
                if mejor.map(|(_, d)| diff < d).unwrap_or(true) {
                    mejor = Some((s, diff));
                }
            }
        }
        let mut grupos: Vec<Vec<(Clave, Vec<u8>)>> = Vec::new();
        match mejor {
            Some((s, _)) => {
                let der = items.split_off(s);
                grupos.push(items);
                grupos.push(der);
            }
            None => {
                let mut actual: Vec<(Clave, Vec<u8>)> = Vec::new();
                let mut usado = 0usize;
                for it in items {
                    let t = tam(&it);
                    if usado + t > cap && !actual.is_empty() {
                        grupos.push(core::mem::take(&mut actual));
                        usado = 0;
                    }
                    usado += t;
                    actual.push(it);
                }
                if !actual.is_empty() {
                    grupos.push(actual);
                }
            }
        }
        let primera_antes = hoja_clave(self.bloque_mut(hoja)?, 0);
        hoja_escribir(self.bloque_mut(hoja)?, nodo, &grupos[0]);
        let primera_ahora = grupos[0][0].0;
        if primera_ahora != primera_antes && c.pasos.len() > 1 {
            self.arreglar_claves(c, 1, &primera_ahora)?;
        }
        let mut nuevas = Vec::new();
        for g in &grupos[1..] {
            let nb = self.nuevo_bloque(raiz_id, 0)?;
            hoja_escribir(self.bloque_mut(nb)?, nodo, g);
            nuevas.push((g[0].0, nb));
        }
        for (k, nb) in nuevas {
            self.insertar_ptr_por_clave(raiz_id, 1, k, nb)?;
        }
        Ok(())
    }

    /// Pone los datos de un ítem: lo crea si no existe y lo reemplaza (con
    /// cualquier largo) si existe.
    pub(crate) fn poner_item(&mut self, raiz_id: u64, clave: Clave, datos: &[u8]) -> R<()> {
        if datos.len() > self.max_item() {
            return Err(ErrorArchivos::Corrupto { texto: "ítem más grande que lo que cabe en una hoja", numero: datos.len() as u64 });
        }
        let (c, exacto) = self.buscar(raiz_id, &clave, true)?;
        if !exacto {
            let hoja = c.pasos[0].bytenr;
            let slot = c.pasos[0].slot;
            let nodo = self.nodo;
            if libre_hoja(self.bloque_mut(hoja)?, nodo) >= datos.len() + ITEM {
                hoja_insertar(self.bloque_mut(hoja)?, nodo, slot, &clave, datos);
                if slot == 0 {
                    self.arreglar_claves(&c, 1, &clave)?;
                }
                return Ok(());
            }
            return self.dividir_hoja(raiz_id, &c, Some((slot, clave, datos)), None);
        }
        let hoja = c.pasos[0].bytenr;
        let slot = c.pasos[0].slot;
        let nodo = self.nodo;
        let b = self.bloque_mut(hoja)?;
        let viejo = hoja_tam(b, slot);
        if datos.len() <= viejo || libre_hoja(b, nodo) >= datos.len() - viejo {
            hoja_reemplazar(b, slot, datos);
            return Ok(());
        }
        self.dividir_hoja(raiz_id, &c, None, Some((slot, datos)))
    }

    /// Cambia en su lugar los datos de un ítem existente (mismo largo).
    /// `false` si no existe.
    pub(crate) fn modificar_item(&mut self, raiz_id: u64, clave: Clave, f: &mut dyn FnMut(&mut [u8])) -> R<bool> {
        if self.item(raiz_id, clave)?.is_none() {
            return Ok(false);
        }
        let (c, exacto) = self.buscar(raiz_id, &clave, true)?;
        if !exacto {
            return Ok(false);
        }
        let b = self.bloque_mut(c.pasos[0].bytenr)?;
        let s = c.pasos[0].slot;
        let ini = CABECERA + hoja_desp(b, s);
        let fin = ini + hoja_tam(b, s);
        f(&mut b[ini..fin]);
        Ok(true)
    }

    /// Borra el ítem con la clave exacta; `false` si no existía.
    pub(crate) fn borrar_item(&mut self, raiz_id: u64, clave: &Clave) -> R<bool> {
        let (_, existe) = self.buscar(raiz_id, clave, false)?;
        if !existe {
            return Ok(false);
        }
        let (c, exacto) = self.buscar(raiz_id, clave, true)?;
        if !exacto {
            return Ok(false);
        }
        let hoja = c.pasos[0].bytenr;
        let slot = c.pasos[0].slot;
        let b = self.bloque_mut(hoja)?;
        hoja_borrar(b, slot);
        let n = cab_items(b);
        if n == 0 && c.pasos.len() > 1 {
            self.soltar_bloque(raiz_id, hoja, 0);
            self.quitar_ptr(raiz_id, &c, 1)?;
        } else if slot == 0 && n > 0 {
            let k = hoja_clave(self.bloque_mut(hoja)?, 0);
            self.arreglar_claves(&c, 1, &k)?;
        }
        self.colapsar_raiz(raiz_id)?;
        Ok(true)
    }

    fn quitar_ptr(&mut self, raiz_id: u64, c: &Camino, nivel: usize) -> R<()> {
        let p = c.pasos[nivel];
        let b = self.bloque_mut(p.bytenr)?;
        nodo_borrar(b, p.slot);
        let n = cab_items(b);
        if n == 0 {
            if nivel + 1 < c.pasos.len() {
                self.soltar_bloque(raiz_id, p.bytenr, nivel as u8);
                return self.quitar_ptr(raiz_id, c, nivel + 1);
            }
            // La raíz se quedó sin hijos: el árbol queda con una hoja vacía.
            let hoja = self.nuevo_bloque(raiz_id, 0)?;
            self.soltar_bloque(raiz_id, p.bytenr, nivel as u8);
            if let Some(r) = self.raices.get_mut(&raiz_id) {
                r.bytenr = hoja;
                r.nivel = 0;
                r.sucia = true;
            }
        } else if p.slot == 0 {
            let k = nodo_clave(self.bloque_mut(p.bytenr)?, 0);
            self.arreglar_claves(c, nivel + 1, &k)?;
        }
        Ok(())
    }

    /// Mientras la raíz sea un nodo con un solo hijo, el hijo (copiado) pasa a
    /// ser la raíz.
    fn colapsar_raiz(&mut self, raiz_id: u64) -> R<()> {
        loop {
            let (bytenr, nivel) = self.raiz_de(raiz_id)?;
            if nivel == 0 {
                return Ok(());
            }
            let b = self.bloque(bytenr, Some(nivel), None)?;
            if cab_items(&b) != 1 || !self.sucios.contains(&bytenr) {
                return Ok(());
            }
            let hijo = nodo_ptr(&b, 0);
            let g = nodo_gen(&b, 0);
            drop(b);
            let hijo = self.cow(raiz_id, Some((bytenr, 0)), hijo, nivel - 1, Some(g))?;
            self.soltar_bloque(raiz_id, bytenr, nivel);
            if let Some(r) = self.raices.get_mut(&raiz_id) {
                r.bytenr = hijo;
                r.nivel = nivel - 1;
                r.sucia = true;
            }
        }
    }

    /// Borra todos los ítems con clave en `[desde, hasta]`; devuelve cuántos.
    pub(crate) fn borrar_entre(&mut self, raiz_id: u64, desde: Clave, hasta: Clave) -> R<usize> {
        let claves = self.claves_entre(raiz_id, desde, hasta)?;
        for k in &claves {
            self.borrar_item(raiz_id, k)?;
        }
        Ok(claves.len())
    }
}
