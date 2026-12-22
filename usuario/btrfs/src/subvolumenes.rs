//! Subvolúmenes e instantáneas: crear, copiar (instantánea), quitar y soltar
//! el árbol de un subvolumen muerto, listar, y el árbol de UUID.

use alloc::vec;
use alloc::vec::Vec;

use crate::formato::*;
use crate::nodos::DIR_SUBVOL;
use crate::referencias::Backref;
use crate::*;

/// Lo que se cuenta de un subvolumen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoSubvolumen {
    pub id: u64,
    /// Subvolumen que lo contiene (0 si no está enlazado en ninguno).
    pub padre: u64,
    /// Directorio del padre donde está.
    pub directorio: u64,
    pub nombre: Vec<u8>,
    pub generacion: u64,
    /// Generación en que se creó (para una instantánea, la de la copia).
    pub creado_en: u64,
    pub solo_lectura: bool,
    pub uuid: [u8; 16],
    /// UUID del subvolumen del que es instantánea (cero si no lo es).
    pub uuid_padre: [u8; 16],
    /// Borrado y esperando que se suelte su árbol.
    pub muerto: bool,
}

impl<B: AparatoBloques> Volumen<B> {
    /// Un número de árbol libre para un subvolumen nuevo.
    pub(crate) fn nuevo_id_subvol(&mut self) -> R<u64> {
        let mut n = objeto::PRIMERO_LIBRE;
        if let Some((k, _)) = self.anterior_o_igual(objeto::ARBOL_RAIZ, Clave::nueva(objeto::ULTIMO_LIBRE, u8::MAX, u64::MAX))? {
            if k.objeto >= objeto::PRIMERO_LIBRE {
                n = n.max(k.objeto + 1);
            }
        }
        let mut max_huerfano = 0;
        self.recorrer(objeto::ARBOL_RAIZ, Clave::nueva(objeto::HUERFANO, tipo::HUERFANO, 0), &mut |k, _| {
            if k.objeto != objeto::HUERFANO || k.tipo != tipo::HUERFANO {
                return false;
            }
            max_huerfano = max_huerfano.max(k.desp);
            true
        })?;
        n = n.max(max_huerfano + 1);
        if let Some((&ultimo, _)) = self.raices.range(..objeto::ULTIMO_LIBRE).next_back() {
            if ultimo >= objeto::PRIMERO_LIBRE {
                n = n.max(ultimo + 1);
            }
        }
        if n > objeto::ULTIMO_LIBRE {
            return Err(ErrorArchivos::SinNodos);
        }
        Ok(n)
    }

    /// Un UUID nuevo (versión 4), sacado de lo que distingue a este momento:
    /// el volumen, la generación, el número del subvolumen, la hora y un
    /// contador.
    pub(crate) fn nuevo_uuid(&mut self, id: u64) -> [u8; 16] {
        self.contador_uuid += 1;
        let mut semilla = Vec::new();
        semilla.extend_from_slice(&self.sb.fsid());
        semilla.extend_from_slice(&self.trans.to_le_bytes());
        semilla.extend_from_slice(&id.to_le_bytes());
        semilla.extend_from_slice(&self.ahora.segundos.to_le_bytes());
        semilla.extend_from_slice(&self.ahora.nanosegundos.to_le_bytes());
        semilla.extend_from_slice(&self.contador_uuid.to_le_bytes());
        let h = sumas::sha256(&semilla);
        let mut u = [0u8; 16];
        u.copy_from_slice(&h[..16]);
        u[6] = (u[6] & 0x0f) | 0x40;
        u[8] = (u[8] & 0x3f) | 0x80;
        u
    }

    fn clave_uuid(uuid: &[u8; 16], t: u8) -> Clave {
        Clave::nueva(u64_en(uuid, 0), t, u64_en(uuid, 8))
    }

    fn agregar_uuid(&mut self, uuid: &[u8; 16], id: u64) -> R<()> {
        if !self.raices.contains_key(&objeto::ARBOL_UUID) || *uuid == [0; 16] {
            return Ok(());
        }
        let k = Self::clave_uuid(uuid, tipo::UUID_SUBVOL);
        let mut v = self.item(objeto::ARBOL_UUID, k)?.unwrap_or_default();
        if v.chunks(8).any(|c| c.len() == 8 && u64_en(c, 0) == id) {
            return Ok(());
        }
        v.extend_from_slice(&id.to_le_bytes());
        self.poner_item(objeto::ARBOL_UUID, k, &v)
    }

    fn quitar_uuid(&mut self, uuid: &[u8; 16], t: u8, id: u64) -> R<()> {
        if !self.raices.contains_key(&objeto::ARBOL_UUID) || *uuid == [0; 16] {
            return Ok(());
        }
        let k = Self::clave_uuid(uuid, t);
        if let Some(v) = self.item(objeto::ARBOL_UUID, k)? {
            let queda: Vec<u8> = v.chunks(8).filter(|c| c.len() == 8 && u64_en(c, 0) != id).flatten().copied().collect();
            if queda.is_empty() {
                self.borrar_item(objeto::ARBOL_UUID, &k)?;
            } else if queda.len() != v.len() {
                self.poner_item(objeto::ARBOL_UUID, k, &queda)?;
            }
        }
        Ok(())
    }

    fn poner_tiempo_raiz(item: &mut [u8], o: usize, t: Tiempo) {
        poner_u64(item, o, t.segundos as u64);
        poner_u32(item, o + 8, t.nanosegundos);
    }

    /// Enlaza el subvolumen `id` como `nombre` en `(s, dir)`.
    fn enlazar_subvolumen(&mut self, s: u64, dir: u64, nombre: &[u8], id: u64, desp_ubicacion: u64) -> R<()> {
        let indice = self.nuevo_indice(s, dir)?;
        let r = ref_raiz_bytes(dir, indice, nombre);
        self.insertar_item(objeto::ARBOL_RAIZ, Clave::nueva(s, tipo::RAIZ_REF, id), &r)?;
        self.insertar_item(objeto::ARBOL_RAIZ, Clave::nueva(id, tipo::RAIZ_REF_INVERSA, s), &r)?;
        self.agregar_entrada(s, dir, nombre, Clave::nueva(id, tipo::RAIZ, desp_ubicacion), tipo_entrada::DIRECTORIO, indice)?;
        if let Some(n) = self.subdirs.get_mut(&(s, dir)) {
            *n += 1;
        }
        Ok(())
    }

    /// Cambia el nombre y el lugar con que el subvolumen `id` está enlazado en
    /// `s` (al renombrarlo).
    pub(crate) fn mover_ref_subvolumen(&mut self, s: u64, id: u64, dir: u64, indice: u64, nombre: &[u8]) -> R<()> {
        let r = ref_raiz_bytes(dir, indice, nombre);
        self.poner_item(objeto::ARBOL_RAIZ, Clave::nueva(s, tipo::RAIZ_REF, id), &r)?;
        self.poner_item(objeto::ARBOL_RAIZ, Clave::nueva(id, tipo::RAIZ_REF_INVERSA, s), &r)
    }

    /// Si el subvolumen se puede quitar: no es el del montaje ni el
    /// predeterminado, no contiene otros subvolúmenes y (si no se fuerza) su
    /// directorio raíz está vacío.
    pub(crate) fn comprobar_subvol_quitable(&mut self, id: u64, forzar: bool) -> R<()> {
        if id == objeto::ARBOL_FS || id == self.raiz_montaje.0 {
            return Err(ErrorArchivos::Ocupado);
        }
        let hash = sumas::hash_nombre(b"default");
        if let Some(item) = self.item(objeto::ARBOL_RAIZ, Clave::nueva(objeto::DIR_ARBOL_RAIZ, tipo::DIR, hash))? {
            if entradas(&item).map(|es| es.iter().any(|e| e.nombre == b"default" && e.ubicacion.objeto == id)).unwrap_or(false) {
                return Err(ErrorArchivos::Ocupado);
            }
        }
        let mut tiene_hijos = false;
        self.recorrer(objeto::ARBOL_RAIZ, Clave::nueva(id, tipo::RAIZ_REF, 0), &mut |k, _| {
            if k.objeto == id && k.tipo == tipo::RAIZ_REF {
                tiene_hijos = true;
            }
            false
        })?;
        if tiene_hijos {
            return Err(ErrorArchivos::DirectorioNoVacio);
        }
        if !forzar {
            let d = self.raices.get(&id).map(|r| r.dir_raiz()).unwrap_or(DIR_SUBVOL);
            let mut vacio = true;
            self.recorrer(id, Clave::nueva(d, tipo::DIR_INDICE, 0), &mut |k, _| {
                if k.objeto == d && k.tipo == tipo::DIR_INDICE {
                    vacio = false;
                }
                false
            })?;
            if !vacio {
                return Err(ErrorArchivos::DirectorioNoVacio);
            }
        }
        Ok(())
    }

    /// Quita el nombre del subvolumen y lo deja muerto (sin referencias, con
    /// su marca de huérfano en el árbol raíz) hasta que se suelte su árbol.
    pub(crate) fn desligar_subvolumen(&mut self, s: u64, dir: u64, nombre: &[u8], id: u64) -> R<()> {
        self.quitar_entrada(s, dir, nombre)?;
        self.borrar_item(objeto::ARBOL_RAIZ, &Clave::nueva(s, tipo::RAIZ_REF, id))?;
        self.borrar_item(objeto::ARBOL_RAIZ, &Clave::nueva(id, tipo::RAIZ_REF_INVERSA, s))?;
        if let Some(n) = self.subdirs.get_mut(&(s, dir)) {
            *n = n.saturating_sub(1);
        }
        let t = self.trans;
        if let Some(r) = self.raices.get_mut(&id) {
            if r.item.len() >= raiz::TAMANO_VIEJO {
                poner_u32(&mut r.item, raiz::REFS, 0);
                let f = u64_en(&r.item, raiz::BANDERAS);
                poner_u64(&mut r.item, raiz::BANDERAS, f | bandera_raiz::MUERTA);
            }
            if r.item.len() >= raiz::TAMANO {
                poner_u64(&mut r.item, raiz::CTRANSID, t);
            }
            r.sucia = true;
        }
        self.poner_item(objeto::ARBOL_RAIZ, Clave::nueva(objeto::HUERFANO, tipo::HUERFANO, id), &[])?;
        self.subvols_borrados.insert(id);
        Ok(())
    }

    /// Convierte a referencias completas los bloques compartidos de un árbol
    /// que muere y que son suyos (sus hijos dejan de depender de él por
    /// nombre), bajando por los que también son suyos.
    fn convertir_compartidos(&mut self, id: u64, bytenr: u64, nivel: u8, generacion_esperada: Option<u64>, desde_gen: u64) -> R<()> {
        let b = self.bloque(bytenr, Some(nivel), generacion_esperada)?;
        if cab_dueno(&b) != id {
            return Ok(());
        }
        let (_, banderas) = self.info_extension_arbol(bytenr, nivel)?;
        if banderas & extension::REF_COMPLETA == 0 {
            self.cambiar_refs_hijos(&b, true, 1)?;
            self.cambiar_refs_hijos(&b, false, -1)?;
            self.ref_bandera(bytenr, nivel, extension::REF_COMPLETA);
        }
        if nivel > 0 {
            for i in 0..cab_items(&b) {
                let g = nodo_gen(&b, i);
                if g > desde_gen {
                    self.convertir_compartidos(id, nodo_ptr(&b, i), nivel - 1, Some(g), desde_gen)?;
                }
            }
        }
        Ok(())
    }

    /// Suelta un bloque del árbol que muere: si lo comparte con otros solo
    /// quita esta referencia; si es solo suyo, suelta sus hijos y lo libera.
    fn soltar_bloque_muerto(&mut self, id: u64, bytenr: u64, nivel: u8, generacion_esperada: Option<u64>, nuestra: Backref, desde_gen: u64) -> R<()> {
        let nodo = self.nodo as u64;
        let (refs, banderas) = self.info_extension_arbol(bytenr, nivel)?;
        if refs > 1 {
            // Lo que queda compartido deja de alcanzarse desde este árbol
            // sin que cambien sus cuentas: para las cuotas se lo anota.
            self.marcar_subarbol_cuotas(bytenr, nivel)?;
            self.convertir_compartidos(id, bytenr, nivel, generacion_esperada, desde_gen)?;
            self.ref_cambiar(bytenr, nodo, true, nivel, nuestra, -1, false);
            return Ok(());
        }
        let b = self.bloque(bytenr, Some(nivel), generacion_esperada)?;
        let completa = banderas & extension::REF_COMPLETA != 0;
        if nivel > 0 {
            let dueno = cab_dueno(&b);
            for i in 0..cab_items(&b) {
                let hijo = nodo_ptr(&b, i);
                let g = nodo_gen(&b, i);
                let r = if completa { Backref::ArbolCompartido(bytenr) } else { Backref::Arbol(dueno) };
                self.soltar_bloque_muerto(id, hijo, nivel - 1, Some(g), r, desde_gen)?;
            }
        } else {
            self.cambiar_refs_hijos(&b, completa, -1)?;
        }
        drop(b);
        if self.sucios.remove(&bytenr) {
            self.cache.remove(&bytenr);
        }
        self.ref_cambiar(bytenr, nodo, true, nivel, nuestra, -1, false);
        Ok(())
    }

    /// Suelta el árbol de un subvolumen muerto y borra su ítem raíz.
    pub(crate) fn soltar_subvolumen(&mut self, id: u64) -> R<()> {
        self.empezar()?;
        if !self.cargar_raiz(id)? {
            // Ya no tiene ítem raíz: solo queda la marca.
            self.borrar_item(objeto::ARBOL_RAIZ, &Clave::nueva(objeto::HUERFANO, tipo::HUERFANO, id))?;
            self.subvols_borrados.remove(&id);
            return Ok(());
        }
        let (bytenr, nivel, clave, item) = {
            let r = &self.raices[&id];
            (r.bytenr, r.nivel, r.clave_item, r.item.clone())
        };
        let desde_gen = clave.desp;
        self.soltar_bloque_muerto(id, bytenr, nivel, None, Backref::Arbol(id), desde_gen)?;
        self.raices.remove(&id);
        self.borrar_item(objeto::ARBOL_RAIZ, &clave)?;
        self.borrar_item(objeto::ARBOL_RAIZ, &Clave::nueva(objeto::HUERFANO, tipo::HUERFANO, id))?;
        // Referencias de raíz que pudieran quedar.
        let restos = self.claves_entre(objeto::ARBOL_RAIZ, Clave::nueva(id, tipo::RAIZ_REF_INVERSA, 0), Clave::nueva(id, tipo::RAIZ_REF, u64::MAX))?;
        for k in restos {
            self.borrar_item(objeto::ARBOL_RAIZ, &k)?;
        }
        if item.len() >= raiz::TAMANO {
            let mut u = [0u8; 16];
            u.copy_from_slice(&item[raiz::UUID..raiz::UUID + 16]);
            self.quitar_uuid(&u, tipo::UUID_SUBVOL, id)?;
            u.copy_from_slice(&item[raiz::UUID_RECIBIDO..raiz::UUID_RECIBIDO + 16]);
            self.quitar_uuid(&u, tipo::UUID_RECIBIDO, id)?;
        }
        self.subvols_borrados.remove(&id);
        self.proximo_nodo.remove(&id);
        self.subdirs.retain(|(s, _), _| *s != id);
        self.proximo_indice.retain(|(s, _), _| *s != id);
        Ok(())
    }

    /// Comprobaciones de un nombre nuevo en un directorio. Devuelve `(s, dir)`.
    fn preparar_subvol(&mut self, directorio: Nodo, nombre: &[u8]) -> R<(u64, u64)> {
        let (s, dir) = self.ubicar(directorio)?;
        self.comprobar_escritura()?;
        if dir == objeto::DIR_SUBVOL_VACIO {
            return Err(ErrorArchivos::NoSoportado);
        }
        self.comprobar_subvol(s)?;
        comprobar_nombre(nombre)?;
        if nombre.len() > NOMBRE_MAXIMO {
            return Err(ErrorArchivos::NombreLargo);
        }
        let d = self.leer_inodo(s, dir)?;
        if !d.es_directorio() {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        if self.buscar_entrada(s, dir, nombre)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        Ok((s, dir))
    }

    /// Crea un subvolumen vacío llamado `nombre` en `directorio`. Devuelve
    /// el nodo de su directorio raíz.
    pub fn crear_subvolumen(&mut self, directorio: Nodo, nombre: &[u8], permisos: Permisos, dueno: u32, grupo: u32) -> Result<Nodo, ErrorArchivos> {
        let (s, dir) = self.preparar_subvol(directorio, nombre)?;
        self.operacion(&mut |v| {
            v.empezar()?;
            let id = v.nuevo_id_subvol()?;
            let t = v.trans;
            let ahora = v.ahora;
            let uuid = v.nuevo_uuid(id);
            let mut item = vec![0u8; raiz::TAMANO];
            let ino_raiz = Inodo { generacion: 1, tamano: 3, enlaces: 1, nbytes: v.nodo as u64, modo: modo::DIRECTORIO | 0o755, ..Inodo::default() };
            ino_raiz.escribir(&mut item[..TAMANO_INODO]);
            poner_u64(&mut item, raiz::GENERACION, t);
            poner_u64(&mut item, raiz::DIR_RAIZ, DIR_SUBVOL);
            poner_u32(&mut item, raiz::REFS, 1);
            poner_u64(&mut item, raiz::GENERACION_V2, t);
            item[raiz::UUID..raiz::UUID + 16].copy_from_slice(&uuid);
            poner_u64(&mut item, raiz::CTRANSID, t);
            poner_u64(&mut item, raiz::OTRANSID, t);
            Self::poner_tiempo_raiz(&mut item, raiz::CTIME, ahora);
            Self::poner_tiempo_raiz(&mut item, raiz::OTIME, ahora);
            v.raices.insert(id, Raiz { id, bytenr: 0, nivel: 0, clave_item: Clave::nueva(id, tipo::RAIZ, 0), item, sucia: true });
            let hoja = v.nuevo_bloque(id, 0)?;
            if let Some(r) = v.raices.get_mut(&id) {
                r.bytenr = hoja;
            }
            let tt = tiempo_a_disco(ahora);
            let i = Inodo {
                generacion: t,
                transid: t,
                enlaces: 1,
                uid: dueno,
                gid: grupo,
                modo: modo::DIRECTORIO | (permisos.bits() as u32 & 0o7777),
                secuencia: 1,
                acceso: tt,
                cambio: tt,
                modificacion: tt,
                creacion: tt,
                ..Inodo::default()
            };
            v.insertar_item(id, Clave::nueva(DIR_SUBVOL, tipo::INODO, 0), &i.a_bytes())?;
            v.insertar_item(id, Clave::nueva(DIR_SUBVOL, tipo::REF_INODO, DIR_SUBVOL), &ref_nodo_bytes(0, b".."))?;
            v.enlazar_subvolumen(s, dir, nombre, id, 0)?;
            v.agregar_uuid(&uuid, id)?;
            v.subdirs.insert((id, DIR_SUBVOL), 0);
            v.nodo_de(id, DIR_SUBVOL)
        })
    }

    /// Crea una instantánea del subvolumen cuyo directorio raíz es `origen`,
    /// llamada `nombre` en `directorio`. La copia es inmediata: comparte
    /// todos los bloques con el original hasta que alguno de los dos cambia.
    /// Confirma antes y después (la instantánea es su propia transacción).
    pub fn crear_instantanea(&mut self, origen: Nodo, directorio: Nodo, nombre: &[u8], solo_lectura: bool) -> Result<Nodo, ErrorArchivos> {
        let (so, io) = self.ubicar(origen)?;
        if io == objeto::DIR_SUBVOL_VACIO {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let dir_raiz = self.raices.get(&so).map(|r| r.dir_raiz()).unwrap_or(DIR_SUBVOL);
        if io != dir_raiz {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let (s, dir) = self.preparar_subvol(directorio, nombre)?;
        self.confirmar()?;
        self.operacion(&mut |v| {
            v.empezar()?;
            let t = v.trans;
            let ahora = v.ahora;
            // La raíz del original se copia a esta transacción.
            let (bytenr, nivel) = v.raiz_de(so)?;
            let raiz_origen = v.cow(so, None, bytenr, nivel, None)?;
            if let Some(r) = v.raices.get_mut(&so) {
                if r.item.len() < raiz::TAMANO {
                    r.item.resize(raiz::TAMANO, 0);
                }
                poner_u64(&mut r.item, raiz::ULTIMA_INSTANTANEA, t);
                r.sucia = true;
            }
            let id = v.nuevo_id_subvol()?;
            let uuid = v.nuevo_uuid(id);
            let mut item = v.raices[&so].item.clone();
            let uuid_padre: Vec<u8> = item[raiz::UUID..raiz::UUID + 16].to_vec();
            item[raiz::UUID..raiz::UUID + 16].copy_from_slice(&uuid);
            item[raiz::UUID_PADRE..raiz::UUID_PADRE + 16].copy_from_slice(&uuid_padre);
            item[raiz::UUID_RECIBIDO..raiz::UUID_RECIBIDO + 16].fill(0);
            poner_u64(&mut item, raiz::STRANSID, 0);
            poner_u64(&mut item, raiz::RTRANSID, 0);
            poner_u64(&mut item, raiz::OTRANSID, t);
            Self::poner_tiempo_raiz(&mut item, raiz::OTIME, ahora);
            item[raiz::PROGRESO_BORRADO..raiz::PROGRESO_BORRADO + CLAVE].fill(0);
            item[raiz::NIVEL_BORRADO] = 0;
            poner_u32(&mut item, raiz::REFS, 1);
            let banderas = u64_en(&item, raiz::BANDERAS) & !(bandera_raiz::SOLO_LECTURA | bandera_raiz::MUERTA);
            poner_u64(&mut item, raiz::BANDERAS, banderas | if solo_lectura { bandera_raiz::SOLO_LECTURA } else { 0 });
            poner_u64(&mut item, raiz::ULTIMA_INSTANTANEA, t);
            v.raices.insert(id, Raiz { id, bytenr: 0, nivel, clave_item: Clave::nueva(id, tipo::RAIZ, t), item, sucia: true });
            // La copia de la raíz, con sus hijos referidos también por el
            // árbol nuevo.
            let nuevo = v.asignar_bloque_arbol(id)?;
            let mut b: Vec<u8> = (*v.bloque(raiz_origen, Some(nivel), None)?).clone();
            poner_u64(&mut b, cab::BYTENR, nuevo);
            poner_u64(&mut b, cab::GENERACION, t);
            poner_u64(&mut b, cab::DUENO, id);
            let f = cab_banderas(&b) & 0x00FF_FFFF_FFFF_FFFF & !(CABECERA_ESCRITO | CABECERA_REUBICACION);
            poner_u64(&mut b, cab::BANDERAS, f | (REVISION_MIXTA << 56));
            v.cambiar_refs_hijos(&b, false, 1)?;
            // Todo lo del original pasa a alcanzarse también desde la
            // instantánea: para las cuotas se lo anota.
            v.marcar_subarbol_cuotas(raiz_origen, nivel)?;
            v.guardar_sucio(nuevo, b);
            let nodo = v.nodo as u64;
            v.ref_cambiar(nuevo, nodo, true, nivel, Backref::Arbol(id), 1, true);
            if let Some(r) = v.raices.get_mut(&id) {
                r.bytenr = nuevo;
            }
            v.enlazar_subvolumen(s, dir, nombre, id, u64::MAX)?;
            v.agregar_uuid(&uuid, id)?;
            v.nodo_de(id, dir_raiz)
        })
        .and_then(|n| {
            self.confirmar()?;
            Ok(n)
        })
    }

    /// Borra el subvolumen `nombre` de `directorio` aunque tenga archivos
    /// (no si contiene otros subvolúmenes, ni si es el del montaje o el
    /// predeterminado) y suelta su árbol.
    pub fn borrar_subvolumen(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<(), ErrorArchivos> {
        let (s, dir) = self.ubicar(directorio)?;
        self.comprobar_escritura()?;
        self.comprobar_subvol(s)?;
        let (ubic, _) = self.buscar_entrada(s, dir, nombre)?.ok_or(ErrorArchivos::NoExiste)?;
        if ubic.tipo != tipo::RAIZ {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let id = ubic.objeto;
        if !self.subvol_enlazado(s, dir, id)? {
            return Err(ErrorArchivos::NoExiste);
        }
        self.comprobar_subvol_quitable(id, true)?;
        self.operacion(&mut |v| {
            v.empezar()?;
            v.desligar_subvolumen(s, dir, nombre, id)?;
            v.soltar_subvolumen(id)
        })
    }

    /// Todos los subvolúmenes del volumen (el árbol de archivos principal,
    /// el 5, incluido).
    pub fn subvolumenes(&mut self) -> Result<Vec<InfoSubvolumen>, ErrorArchivos> {
        let mut raices: Vec<(Clave, Vec<u8>)> = Vec::new();
        let mut refs: Vec<(u64, u64, Vec<u8>)> = Vec::new();
        let mut muertos: Vec<u64> = Vec::new();
        self.recorrer(objeto::ARBOL_RAIZ, Clave::MINIMA, &mut |k, d| {
            if k.tipo == tipo::RAIZ && referencias::es_arbol_fs(k.objeto) {
                raices.push((*k, d.to_vec()));
            } else if k.tipo == tipo::RAIZ_REF_INVERSA {
                refs.push((k.objeto, k.desp, d.to_vec()));
            } else if k.objeto == objeto::HUERFANO && k.tipo == tipo::HUERFANO {
                muertos.push(k.desp);
            }
            true
        })?;
        // Los creados en la transacción abierta todavía no están en el árbol.
        for (id, r) in self.raices.iter() {
            if referencias::es_arbol_fs(*id) && !raices.iter().any(|(k, _)| k.objeto == *id) {
                raices.push((r.clave_item, r.item.clone()));
            }
        }
        raices.sort_by_key(|(k, _)| k.objeto);
        let mut v = Vec::new();
        for (k, d) in raices {
            let id = k.objeto;
            // Lo que todavía no se confirmó manda sobre lo escrito.
            let d = self.raices.get(&id).map(|r| r.item.clone()).unwrap_or(d);
            let (padre, directorio, nombre) = match refs.iter().find(|(h, _, _)| *h == id) {
                Some((_, p, r)) => match leer_ref_raiz(r) {
                    Some((dd, _, n)) => (*p, dd, n.to_vec()),
                    None => (*p, 0, Vec::new()),
                },
                None => (0, 0, Vec::new()),
            };
            let mut uuid = [0u8; 16];
            let mut uuid_padre = [0u8; 16];
            let mut creado_en = 0;
            if d.len() >= raiz::TAMANO {
                uuid.copy_from_slice(&d[raiz::UUID..raiz::UUID + 16]);
                uuid_padre.copy_from_slice(&d[raiz::UUID_PADRE..raiz::UUID_PADRE + 16]);
                creado_en = u64_en(&d, raiz::OTRANSID);
            }
            let banderas = if d.len() >= raiz::TAMANO_VIEJO { u64_en(&d, raiz::BANDERAS) } else { 0 };
            let refs_raiz = if d.len() >= raiz::TAMANO_VIEJO { u32_en(&d, raiz::REFS) } else { 1 };
            v.push(InfoSubvolumen {
                id,
                padre,
                directorio,
                nombre,
                generacion: if d.len() >= raiz::TAMANO_VIEJO { u64_en(&d, raiz::GENERACION) } else { 0 },
                creado_en,
                solo_lectura: banderas & bandera_raiz::SOLO_LECTURA != 0,
                uuid,
                uuid_padre,
                muerto: refs_raiz == 0 || muertos.contains(&id),
            });
        }
        Ok(v)
    }
}

fn tiempo_a_disco(t: Tiempo) -> (u64, u32) {
    (t.segundos as u64, t.nanosegundos)
}
