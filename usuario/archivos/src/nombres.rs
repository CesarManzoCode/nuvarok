//! El árbol de nombres: resolución de rutas, cruce de puntos de montaje,
//! atributos efectivos y cuenta de nodos abiertos.
//!
//! # Resolución de una ruta
//! `caminar` recorre la ruta componente por componente desde la raíz del
//! espacio de nombres (ruta que empieza con `/`) o desde un directorio base:
//! - En cada directorio que atraviesa comprueba que la credencial pueda
//!   **buscar** en él (`Acceso::EJECUTAR` según `comun::archivos::permite`),
//!   también para `.` y `..`.
//! - `.` se queda; `..` sube: en la raíz de un montaje sube al directorio
//!   donde está montado (y sigue subiendo si ese directorio es a su vez la
//!   raíz de otro montaje); en la raíz del espacio se queda.
//! - Tras cada componente cruza los montajes que cubren el directorio
//!   (apilados: el último montado es el que se ve), y también tras `..`.
//! - Un enlace simbólico se sigue sustituyendo su destino en la ruta que
//!   queda (si el destino empieza con `/`, desde la raíz del espacio; si no,
//!   desde el directorio que lo contiene). Se siguen a lo más
//!   [`MAX_SIMBOLICOS`] seguidos: más es `DemasiadosSimbolicos`, así un ciclo
//!   termina. El último componente solo se sigue si se pide (o si la ruta
//!   termina en `/`).
//! - Una ruta que termina en `/` exige un directorio.

use alloc::string::String;
use alloc::vec::Vec;

use comun::archivos::{
    Acceso, Atributos, Capacidades, ErrorArchivos, MAX_ENLACE_SIMBOLICO, Nodo, Permisos, TipoNodo, permite,
};

use crate::estado::{Ctx, Fallo, IdMontaje, Ubicacion};
use crate::paginas::IdVolumen;
use crate::servicio::Servicio;

/// Enlaces simbólicos seguidos como mucho al resolver una ruta.
pub const MAX_SIMBOLICOS: u32 = 40;

/// Bytes de una ruta como mucho.
pub const MAX_RUTA: usize = 16 * 1024;

/// Qué se busca al recorrer una ruta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modo {
    /// La ruta entera; `seguir` dice si se sigue un enlace simbólico en el
    /// último componente.
    Completo { seguir: bool },
    /// El directorio que contiene el último componente y su nombre (para
    /// crear, borrar y renombrar). El último componente no se busca.
    Padre,
}

/// El resultado de recorrer una ruta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Camino {
    /// La ruta existe y es esta ubicación.
    Existe(Ubicacion),
    /// Con `Modo::Padre`: el directorio, el nombre del último componente y
    /// si la ruta terminaba en `/`.
    Padre(Ubicacion, Vec<u8>, bool),
}

/// Hasta dónde llegó un recorrido que no sigue enlaces, con los atributos de
/// ese lugar si hubo que mirarlos. `dir` es el directorio del mismo montaje en
/// el que se encontró, si se pasó por él.
pub enum Recorrido {
    Llego { en: Ubicacion, dir: Option<Nodo>, atributos: Option<Atributos>, recorridos: u64 },
    Enlace { en: Ubicacion, dir: Option<Nodo>, atributos: Atributos, recorridos: u64 },
    /// Todo existe menos el último componente; los atributos son del directorio.
    Falta { dir: Ubicacion, atributos: Atributos, nombre: Vec<u8>, recorridos: u64 },
}

impl Servicio {
    /// Cruza los montajes que cubren `u` (el último montado manda).
    pub(crate) fn cruzar(&self, mut u: Ubicacion) -> Ubicacion {
        while let Some(&m) = self.montado_en.get(&u) {
            match self.montajes.get(&m) {
                Some(montaje) => u = Ubicacion { montaje: m, nodo: montaje.raiz },
                None => break,
            }
        }
        u
    }

    /// La raíz del espacio de nombres (con lo que se montó sobre ella).
    pub(crate) fn raiz_de(&self, espacio: u32) -> Result<Ubicacion, ErrorArchivos> {
        let e = self.espacios.get(&espacio).ok_or(ErrorArchivos::NodoInvalido)?;
        let m = self.montajes.get(&e.raiz).ok_or(ErrorArchivos::NodoInvalido)?;
        Ok(self.cruzar(Ubicacion { montaje: m.id, nodo: m.raiz }))
    }

    /// Los atributos de `u` tal como los ve quien pregunta: lo del formato
    /// con el tamaño y la hora de la caché de páginas, y el dueño y los
    /// permisos del montaje en los formatos que no los guardan.
    pub(crate) fn atributos_en(&mut self, u: Ubicacion) -> Result<Atributos, ErrorArchivos> {
        let m = self.montajes.get(&u.montaje).ok_or(ErrorArchivos::NodoInvalido)?;
        let (vid, prop) = (m.volumen, m.propiedad);
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let caps = vol.caps;
        let mut a = vol.volumen.como_sistema().atributos(u.nodo)?;
        self.paginas.superponer(vid, &mut a);
        if !caps.contiene(Capacidades::PERMISOS) {
            a.permisos = match a.tipo {
                TipoNodo::Directorio => prop.permisos_directorios,
                TipoNodo::EnlaceSimbolico => Permisos::RWX,
                _ => prop.permisos_archivos,
            };
        }
        if !caps.contiene(Capacidades::DUENOS) {
            a.dueno = prop.dueno;
            a.grupo = prop.grupo;
        }
        Ok(a)
    }

    /// Recorre una ruta sin seguir ningún enlace simbólico: para quien arma su
    /// propio árbol de nombres y necesita ver dónde hay enlaces. Cuenta los
    /// componentes recorridos. Sin `exigir` no mira los permisos de los
    /// directorios: solo para reconocer lo que ya se tiene abierto, sin decir nada
    /// de lo que hay por el camino.
    pub(crate) fn recorrer_sin_seguir(
        &mut self,
        c: &Ctx,
        exigir: bool,
        base: Option<Ubicacion>,
        ruta: &[u8],
    ) -> Result<Recorrido, ErrorArchivos> {
        if ruta.len() > MAX_RUTA {
            return Err(ErrorArchivos::NombreLargo);
        }
        if ruta.contains(&0) {
            return Err(ErrorArchivos::NombreInvalido);
        }
        let raiz = self.raiz_de(c.espacio)?;
        let mut actual = match base {
            Some(b) if ruta.first() != Some(&b'/') => b,
            _ => raiz,
        };
        // Los atributos de `actual`, si ya se miraron al llegar a él.
        let mut conocidos: Option<Atributos> = None;
        let mut dir: Option<Nodo> = None;
        let mut recorridos = 0u64;
        let mut partes = ruta.split(|b| *b == b'/').filter(|p| !p.is_empty()).peekable();
        while let Some(comp) = partes.next() {
            let da = match conocidos.take() {
                Some(a) => a,
                None => self.atributos_en(actual)?,
            };
            if da.tipo != TipoNodo::Directorio {
                return Err(ErrorArchivos::NoEsDirectorio);
            }
            if exigir && !permite(&da, &c.para(actual.montaje), Acceso::EJECUTAR) {
                return Err(ErrorArchivos::SinPermiso);
            }
            recorridos += 1;
            if comp == b"." {
                conocidos = Some(da);
                continue;
            }
            if comp == b".." {
                let arriba = self.subir(actual)?;
                actual = self.cruzar(arriba);
                dir = None;
                continue;
            }
            let nodo = match self.buscar_en(actual, comp) {
                Ok(n) => n,
                Err(ErrorArchivos::NoExiste) if partes.peek().is_none() => {
                    return Ok(Recorrido::Falta { dir: actual, atributos: da, nombre: comp.to_vec(), recorridos: recorridos - 1 });
                }
                Err(e) => return Err(e),
            };
            let sig = Ubicacion { montaje: actual.montaje, nodo };
            let a = self.atributos_en(sig)?;
            if a.tipo == TipoNodo::EnlaceSimbolico {
                return Ok(Recorrido::Enlace { en: sig, dir: Some(actual.nodo), atributos: a, recorridos });
            }
            let contiene = actual.nodo;
            actual = self.cruzar(sig);
            dir = (actual == sig).then_some(contiene);
            conocidos = (actual == sig).then_some(a);
        }
        Ok(Recorrido::Llego { en: actual, dir, atributos: conocidos, recorridos })
    }

    /// El nodo `nombre` de un directorio.
    pub(crate) fn buscar_en(&mut self, dir: Ubicacion, nombre: &[u8]) -> Result<Nodo, ErrorArchivos> {
        let vid = self.montajes.get(&dir.montaje).ok_or(ErrorArchivos::NodoInvalido)?.volumen;
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        fs.buscar(dir.nodo, nombre)
    }

    /// El destino de un enlace simbólico.
    pub(crate) fn leer_enlace(&mut self, u: Ubicacion) -> Result<Vec<u8>, ErrorArchivos> {
        let vid = self.montajes.get(&u.montaje).ok_or(ErrorArchivos::NodoInvalido)?.volumen;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let mut buf = alloc::vec![0u8; MAX_ENLACE_SIMBOLICO];
        let total = vol.volumen.como_sistema().leer_simbolico(u.nodo, &mut buf)?;
        buf.truncate(total.min(MAX_ENLACE_SIMBOLICO));
        Ok(buf)
    }

    /// Sube un directorio (`..`): en la raíz de un montaje, al directorio
    /// donde está montado.
    fn subir(&mut self, mut actual: Ubicacion) -> Result<Ubicacion, ErrorArchivos> {
        loop {
            let m = self.montajes.get(&actual.montaje).ok_or(ErrorArchivos::NodoInvalido)?;
            if actual.nodo == m.raiz {
                if m.desmontando {
                    return Ok(actual);
                }
                match m.padre {
                    Some(p) => {
                        actual = p;
                        continue;
                    }
                    None => return Ok(actual),
                }
            }
            break;
        }
        let nodo = self.buscar_en(actual, b"..")?;
        Ok(Ubicacion { montaje: actual.montaje, nodo })
    }

    /// La ruta de `u` (un directorio) desde `raiz`, subiendo por sus padres:
    /// los dos se reconocen por su ubicación, no por un nombre. `NoExiste` si
    /// `u` no está debajo de `raiz`.
    pub(crate) fn camino_desde(&mut self, raiz: Ubicacion, u: Ubicacion) -> Result<Vec<u8>, ErrorArchivos> {
        let mut nombres: Vec<Vec<u8>> = Vec::new();
        let mut largo = 0usize;
        let mut actual = u;
        while actual != raiz {
            let m = self.montajes.get(&actual.montaje).ok_or(ErrorArchivos::NodoInvalido)?;
            if actual.nodo == m.raiz {
                actual = m.padre.filter(|_| !m.desmontando).ok_or(ErrorArchivos::NoExiste)?;
                continue;
            }
            let arriba = Ubicacion { montaje: actual.montaje, nodo: self.buscar_en(actual, b"..")? };
            // La raíz del volumen, por fuera del directorio que se montó.
            if arriba == actual {
                return Err(ErrorArchivos::NoExiste);
            }
            let nombre = self.nombre_en(arriba, actual.nodo)?;
            largo += nombre.len() + 1;
            if largo > MAX_RUTA {
                return Err(ErrorArchivos::NombreLargo);
            }
            nombres.push(nombre);
            actual = arriba;
        }
        nombres.reverse();
        Ok(nombres.join(&b'/'))
    }

    /// Con qué nombre está `nodo` en `dir`.
    pub(crate) fn nombre_en(&mut self, dir: Ubicacion, nodo: Nodo) -> Result<Vec<u8>, ErrorArchivos> {
        let vid = self.montajes.get(&dir.montaje).ok_or(ErrorArchivos::NodoInvalido)?.volumen;
        let h = self.hora;
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let fs = vol.volumen.como_sistema();
        fs.poner_hora(h);
        let mut hallado: Option<Vec<u8>> = None;
        let mut posicion = 0u64;
        loop {
            let r = fs.leer_directorio(dir.nodo, posicion, &mut |e| {
                if e.nodo == nodo && e.nombre != b"." && e.nombre != b".." {
                    hallado = Some(e.nombre.to_vec());
                }
                hallado.is_none()
            })?;
            if let Some(nombre) = hallado {
                return Ok(nombre);
            }
            if r.termino || r.siguiente == posicion {
                return Err(ErrorArchivos::NoExiste);
            }
            posicion = r.siguiente;
        }
    }

    /// Por qué montaje del espacio de nombres de `c` se ve lo que otra conexión
    /// tiene abierto en `u`. `dir` es el directorio en el que lo encontró, si se
    /// sabe. `NoExiste` si por ninguno.
    ///
    /// En una conexión limitada, lo que está en su zona se ve por ella, donde
    /// tiene su otra credencial. Un archivo no sabe en qué directorio está: si ya
    /// no está en `dir`, se toma como de fuera, que nunca da más permisos.
    pub(crate) fn montaje_para(
        &mut self,
        c: &Ctx,
        u: Ubicacion,
        directorio: bool,
        dir: Option<Nodo>,
    ) -> Result<IdMontaje, ErrorArchivos> {
        let m = self.montajes.get(&u.montaje).ok_or(ErrorArchivos::NodoInvalido)?;
        if m.espacio == c.espacio {
            return Ok(u.montaje);
        }
        let volumen = m.volumen;
        let zona = c.zona.and_then(|z| self.montajes.get(&z.montaje)).filter(|z| z.volumen == volumen);
        if let Some(raiz) = zona.map(|z| Ubicacion { montaje: z.id, nodo: z.raiz }) {
            let desde = match dir {
                _ if directorio => Some(u.nodo),
                Some(d) => match self.nombre_en(Ubicacion { montaje: u.montaje, nodo: d }, u.nodo) {
                    Ok(_) => Some(d),
                    Err(ErrorArchivos::NoExiste | ErrorArchivos::NodoInvalido | ErrorArchivos::NoEsDirectorio) => None,
                    Err(e) => return Err(e),
                },
                None => None,
            };
            if let Some(nodo) = desde
                && self.cuelga_de(raiz, nodo)?
            {
                return Ok(raiz.montaje);
            }
        }
        // El mismo montaje en el otro espacio; y si es un directorio enlazado
        // sobre sí mismo (la zona de otra conexión), el que tiene debajo.
        let mut actual = u.montaje;
        loop {
            let m = self.montajes.get(&actual).ok_or(ErrorArchivos::NodoInvalido)?;
            let mut suyos = self.montajes.values().filter(|x| x.espacio == c.espacio && !x.desmontando);
            if let Some(x) = suyos.find(|x| x.familia == m.familia) {
                return Ok(x.id);
            }
            let debajo = m.padre.filter(|p| p.nodo == m.raiz).ok_or(ErrorArchivos::NoExiste)?;
            if self.montajes.get(&debajo.montaje).is_none_or(|x| x.volumen != volumen) {
                return Err(ErrorArchivos::NoExiste);
            }
            actual = debajo.montaje;
        }
    }

    /// Si el directorio `nodo` es `raiz` o está debajo, en el mismo volumen. Lo
    /// que ya no tiene nombre no está debajo de nada.
    fn cuelga_de(&mut self, raiz: Ubicacion, nodo: Nodo) -> Result<bool, ErrorArchivos> {
        let vid = self.montajes.get(&raiz.montaje).ok_or(ErrorArchivos::NodoInvalido)?.volumen;
        if self.volumenes.get(&vid).and_then(|v| v.abiertos.get(&nodo)).is_some_and(|a| a.huerfano) {
            return Ok(false);
        }
        let mut actual = Ubicacion { montaje: raiz.montaje, nodo };
        // Con tope: en un volumen dañado los padres pueden dar vueltas.
        for _ in 0..MAX_RUTA {
            if actual == raiz {
                return Ok(true);
            }
            let arriba = self.buscar_en(actual, b"..")?;
            if arriba == actual.nodo {
                return Ok(false);
            }
            actual.nodo = arriba;
        }
        Ok(false)
    }

    /// Recorre una ruta (ver el comentario del módulo).
    pub(crate) fn caminar(
        &mut self,
        espacio: u32,
        c: &Ctx,
        base: Option<Ubicacion>,
        ruta: &[u8],
        modo: Modo,
    ) -> Result<Camino, ErrorArchivos> {
        if ruta.is_empty() {
            return Err(ErrorArchivos::NoExiste);
        }
        if ruta.len() > MAX_RUTA {
            return Err(ErrorArchivos::NombreLargo);
        }
        if ruta.contains(&0) {
            return Err(ErrorArchivos::NombreInvalido);
        }
        let exigir_directorio = ruta.last() == Some(&b'/');
        let raiz = self.raiz_de(espacio)?;
        let mut actual = if ruta[0] == b'/' { raiz } else { base.unwrap_or(raiz) };
        let mut resto: Vec<u8> = ruta.to_vec();
        let mut i = 0usize;
        let mut simbolicos = 0u32;
        // Los atributos de `actual`, si ya se miraron al llegar a él.
        let mut conocidos: Option<Atributos> = None;
        loop {
            while i < resto.len() && resto[i] == b'/' {
                i += 1;
            }
            if i >= resto.len() {
                if exigir_directorio && self.atributos_en(actual)?.tipo != TipoNodo::Directorio {
                    return Err(ErrorArchivos::NoEsDirectorio);
                }
                return Ok(Camino::Existe(actual));
            }
            let ini = i;
            while i < resto.len() && resto[i] != b'/' {
                i += 1;
            }
            let comp: Vec<u8> = resto[ini..i].to_vec();
            let mut j = i;
            while j < resto.len() && resto[j] == b'/' {
                j += 1;
            }
            let ultimo = j >= resto.len();
            let barra_final = ultimo && j > i;

            let da = match conocidos.take() {
                Some(a) => a,
                None => self.atributos_en(actual)?,
            };
            if da.tipo != TipoNodo::Directorio {
                return Err(ErrorArchivos::NoEsDirectorio);
            }
            if !permite(&da, &c.para(actual.montaje), Acceso::EJECUTAR) {
                return Err(ErrorArchivos::SinPermiso);
            }
            if ultimo && modo == Modo::Padre && comp != b"." && comp != b".." {
                return Ok(Camino::Padre(actual, comp, barra_final));
            }
            if comp == b"." {
                conocidos = Some(da);
                continue;
            }
            if comp == b".." {
                let arriba = self.subir(actual)?;
                actual = self.cruzar(arriba);
                continue;
            }
            let nodo = self.buscar_en(actual, &comp)?;
            let sig = Ubicacion { montaje: actual.montaje, nodo };
            let a = self.atributos_en(sig)?;
            let seguir_ultimo = matches!(modo, Modo::Completo { seguir: true });
            if a.tipo == TipoNodo::EnlaceSimbolico && (!ultimo || seguir_ultimo || barra_final) {
                simbolicos += 1;
                if simbolicos > MAX_SIMBOLICOS {
                    return Err(ErrorArchivos::DemasiadosSimbolicos);
                }
                let mut nuevo = self.leer_enlace(sig)?;
                if nuevo.is_empty() {
                    return Err(ErrorArchivos::NoExiste);
                }
                if nuevo[0] == b'/' {
                    actual = raiz;
                }
                nuevo.extend_from_slice(&resto[i..]);
                resto = nuevo;
                i = 0;
                continue;
            }
            actual = self.cruzar(sig);
            conocidos = (actual == sig).then_some(a);
        }
    }

    /// El directorio base de una operación por ruta: la raíz del espacio
    /// (`manija` 0) o un archivo abierto que es un directorio.
    pub(crate) fn base_de(&self, c: &Ctx, manija: u32) -> Result<Option<Ubicacion>, Fallo> {
        if manija == 0 {
            return Ok(None);
        }
        let conexion = self.conexiones.get(&c.clave).ok_or(biblioteca::Error::ManijaInvalida)?;
        let f = conexion.archivos.get(&manija).ok_or(biblioteca::Error::ManijaInvalida)?;
        if !f.directorio {
            return Err(Fallo::Archivos(ErrorArchivos::NoEsDirectorio));
        }
        Ok(Some(f.ubicacion))
    }

    /// Resuelve una ruta entera y la deja en una ubicación.
    pub(crate) fn resolver(
        &mut self,
        c: &Ctx,
        base: Option<Ubicacion>,
        ruta: &[u8],
        seguir: bool,
    ) -> Result<Ubicacion, ErrorArchivos> {
        match self.caminar(c.espacio, c, base, ruta, Modo::Completo { seguir })? {
            Camino::Existe(u) => Ok(u),
            Camino::Padre(..) => Err(ErrorArchivos::ArgumentoInvalido),
        }
    }

    /// Resuelve la ruta hasta el directorio que contiene al último
    /// componente. `Ok(None)` si la ruta termina en `.`, `..` o es la raíz
    /// (no tiene un último nombre).
    pub(crate) fn resolver_padre(
        &mut self,
        c: &Ctx,
        base: Option<Ubicacion>,
        ruta: &[u8],
    ) -> Result<Option<(Ubicacion, Vec<u8>, bool)>, ErrorArchivos> {
        match self.caminar(c.espacio, c, base, ruta, Modo::Padre)? {
            Camino::Padre(dir, nombre, barra) => Ok(Some((dir, nombre, barra))),
            Camino::Existe(_) => Ok(None),
        }
    }

    // ---- Nodos abiertos --------------------------------------------------

    /// Anota un archivo abierto (o un mapeo) sobre un nodo.
    pub(crate) fn abrir_nodo(&mut self, u: Ubicacion) {
        if let Some(m) = self.montajes.get_mut(&u.montaje) {
            m.abiertos += 1;
            let vid = m.volumen;
            if let Some(v) = self.volumenes.get_mut(&vid) {
                v.abiertos.entry(u.nodo).or_default().cuenta += 1;
            }
        }
    }

    /// Quita un archivo abierto. Al cerrar lo último de un nodo sin nombres
    /// lo libera de verdad en el formato; y si el montaje estaba soltado a la
    /// espera del último cierre, lo termina de desmontar.
    pub(crate) fn cerrar_nodo(&mut self, u: Ubicacion) {
        let Some(m) = self.montajes.get_mut(&u.montaje) else { return };
        m.abiertos = m.abiertos.saturating_sub(1);
        let vid = m.volumen;
        let mut liberar = false;
        if let Some(v) = self.volumenes.get_mut(&vid) {
            if let Some(a) = v.abiertos.get_mut(&u.nodo) {
                a.cuenta = a.cuenta.saturating_sub(1);
                if a.cuenta == 0 {
                    liberar = a.huerfano;
                    v.abiertos.remove(&u.nodo);
                }
            }
        }
        if liberar {
            self.liberar_nodo(vid, u.nodo);
        }
        self.revisar_montaje(u.montaje);
    }

    /// Si el nodo está abierto en el volumen.
    pub(crate) fn esta_abierto(&self, vid: IdVolumen, nodo: Nodo) -> bool {
        self.volumenes.get(&vid).map(|v| v.abiertos.contains_key(&nodo)).unwrap_or(false)
    }

    /// Descarta lo que la caché sabe del nodo y lo libera en el formato.
    pub(crate) fn liberar_nodo(&mut self, vid: IdVolumen, nodo: Nodo) {
        self.paginas.olvidar_nodo(vid, nodo);
        let h = self.hora;
        if let Some(v) = self.volumenes.get_mut(&vid) {
            let fs = v.volumen.como_sistema();
            fs.poner_hora(h);
            if let Err(e) = fs.liberar(nodo) {
                biblioteca::eprintln!("archivos: no se pudo liberar el nodo {} del volumen {}: {}", nodo, vid, e);
            }
        }
    }

    /// Lo que pasa tras quitar el último nombre (o uno de varios) de un nodo.
    pub(crate) fn tras_desenlace(&mut self, vid: IdVolumen, nodo: Nodo, enlaces_restantes: u32) {
        if enlaces_restantes != 0 {
            return;
        }
        if let Some(a) = self.volumenes.get_mut(&vid).and_then(|v| v.abiertos.get_mut(&nodo)) {
            a.huerfano = true;
            return;
        }
        self.liberar_nodo(vid, nodo);
    }

    /// Si algún montaje activo muestra el nodo como su raíz o está montado
    /// sobre él.
    pub(crate) fn nodo_en_montaje(&self, vid: IdVolumen, nodo: Nodo, montaje: IdMontaje) -> bool {
        if self.montado_en.contains_key(&Ubicacion { montaje, nodo }) {
            return true;
        }
        self.montajes.values().any(|m| m.volumen == vid && m.raiz == nodo && !m.desmontando && m.padre.is_some())
    }

    /// Texto de una ruta para los mensajes de error: recortado, para que el
    /// mensaje siempre quepa en la respuesta.
    pub(crate) fn texto_ruta(ruta: &[u8]) -> String {
        let largo = ruta.len().min(1024);
        String::from_utf8_lossy(&ruta[..largo]).into_owned()
    }
}
