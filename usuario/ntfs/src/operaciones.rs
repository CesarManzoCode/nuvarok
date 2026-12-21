//! Las operaciones de archivos del volumen NTFS: lo que exige el rasgo
//! `SistemaArchivos` de `comun::archivos` y los flujos con nombre.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::*;
use comun::bloques::AparatoBloques;

use crate::bytes::*;
use crate::fichero::*;
use crate::formato::*;
use crate::indice::*;
use crate::registro::*;
use crate::texto;
use crate::volumen::{Cursor, MAX_CURSORES, R, Volumen};

/// Posición que devuelve `leer_directorio` al llegar al final.
const POSICION_FIN: u64 = u64::MAX;
/// Lo más grande que puede ser un archivo aquí (el formato admite más; este es
/// el tope de lo que la pieza sabe contar sin desbordar).
const TAMANO_MAXIMO: u64 = 1 << 62;
/// Máximo de nombres (enlaces duros) de un archivo en NTFS.
const MAX_ENLACES: usize = 1023;
/// Cuánto debe estar viejo el acceso para volver a escribirlo al leer.
const SEGUNDOS_ACCESO: i64 = 24 * 3600;

/// Información de un flujo de datos con nombre.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoFlujo {
    /// Nombre en UTF-8.
    pub nombre: Vec<u8>,
    pub tamano: u64,
    pub asignado: u64,
}

/// Un nombre de un archivo (un `$FILE_NAME`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NombreNtfs {
    /// Directorio en el que está el nombre.
    pub padre: u64,
    /// Nombre en UTF-8.
    pub nombre: Vec<u8>,
    /// Espacio de nombres: 0 POSIX, 1 Win32, 2 DOS (el nombre corto), 3 Win32 y DOS.
    pub espacio: u8,
}

/// Lo propio de NTFS que no cabe en `Atributos`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoNtfs {
    /// Atributos de archivo de Windows (solo lectura, oculto, sistema…).
    pub atributos_windows: u32,
    pub cifrado: bool,
    pub comprimido: bool,
    pub disperso: bool,
    /// Etiqueta del punto de reanálisis, si lo es.
    pub reanalisis: Option<u32>,
    pub id_seguridad: u32,
    /// Número de secuencia del registro.
    pub secuencia: u16,
}

impl<B: AparatoBloques> Volumen<B> {
    // ---- Ayudas ----------------------------------------------------------

    fn hora_ntfs(&self) -> u64 {
        texto::a_ntfs(self.ahora)
    }

    fn cargar_nodo(&mut self, n: Nodo) -> R<Fichero> {
        if n != REG_RAIZ && n < REG_PRIMER_USUARIO {
            return Err(ErrorArchivos::NodoInvalido);
        }
        self.cargar(n)
    }

    fn cargar_dir(&mut self, n: Nodo) -> R<Fichero> {
        let f = self.cargar_nodo(n)?;
        if tipo_de(&f) != TipoNodo::Directorio {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        Ok(f)
    }

    fn nombre_a_utf16(&self, nombre: &[u8]) -> R<Vec<u16>> {
        comprobar_nombre(nombre)?;
        let u = texto::utf8_a_utf16(nombre).ok_or(ErrorArchivos::NombreInvalido)?;
        if u.len() > texto::MAX_UNIDADES_NOMBRE {
            return Err(ErrorArchivos::NombreLargo);
        }
        Ok(u)
    }

    /// Anota que el contenido (o solo los atributos) cambió ahora.
    fn tocar(&self, f: &mut Fichero, contenido: bool) {
        let t = self.hora_ntfs();
        if let Some(v) = f.info_mut() {
            if contenido {
                e64(v, 8, t);
            }
            e64(v, 0x10, t);
        }
    }

    fn marcar_por_copiar(&mut self, n: Nodo) {
        if !self.por_copiar.contains(&n) {
            self.por_copiar.push(n);
        }
    }

    pub(crate) fn atributos_de(&self, f: &Fichero) -> Atributos {
        let tipo = tipo_de(f);
        let t = f.tiempos();
        let dir = tipo == TipoNodo::Directorio;
        let std = f.atributos_archivo();
        let (tamano, bloques) = match tipo {
            TipoNodo::Directorio => {
                let t = f.buscar(TIPO_ASIGNACION_INDICE, &NOMBRE_I30).map(|i| f.atributos[i].tam()).unwrap_or(0);
                (t, t / 512)
            }
            TipoNodo::EnlaceSimbolico => (destino_simbolico(f).map(|d| d.len() as u64).unwrap_or(0), 0),
            _ => {
                let mut tam = 0;
                if let Some(i) = f.datos_sin_nombre() {
                    tam = f.atributos[i].tam();
                }
                let mut bl = 0u64;
                for i in f.todos(TIPO_DATOS) {
                    let a = &f.atributos[i];
                    if let Datos::No(n) = &a.datos {
                        bl += if a.banderas & (ATR_COMPRIMIDO | ATR_DISPERSO) != 0 { n.comprimido } else { n.asignado };
                    }
                }
                (tam, bl / 512)
            }
        };
        let permisos = if dir || tipo == TipoNodo::EnlaceSimbolico {
            Permisos(0o777)
        } else if std & ARCH_SOLO_LECTURA != 0 {
            Permisos(0o444)
        } else {
            Permisos(0o666)
        };
        Atributos {
            nodo: f.numero,
            tipo,
            permisos,
            dueno: 0,
            grupo: 0,
            tamano,
            enlaces: if dir { 2 } else { f.cantidad_nombres() as u32 },
            bloques,
            aparato: None,
            acceso: texto::de_ntfs(t[3]),
            modificacion: texto::de_ntfs(t[1]),
            cambio: texto::de_ntfs(t[2]),
            creacion: texto::de_ntfs(t[0]),
        }
    }

    /// Un `$FILE_NAME` para el archivo `f` con ese padre y ese nombre.
    pub(crate) fn nombre_para(&self, f: &Fichero, padre: u64, nombre: &[u16], espacio: u8) -> NombreArchivo {
        let t = f.tiempos();
        let es_dir = f.es_directorio();
        let real = f.datos_sin_nombre().map(|i| f.atributos[i].tam()).unwrap_or(0);
        NombreArchivo {
            padre,
            creacion: t[0],
            modificacion: t[1],
            cambio: t[2],
            acceso: t[3],
            asignado: 0,
            real: if es_dir { 0 } else { real },
            banderas: (f.atributos_archivo() & 0xFFFF) | if es_dir { ARCH_DIRECTORIO_INDICE } else { 0 },
            reanalisis: f.etiqueta_reanalisis().unwrap_or(0),
            espacio,
            nombre: nombre.to_vec(),
        }
    }

    /// El espacio de nombres con que se crea un nombre.
    pub(crate) fn espacio_para(nombre: &[u16]) -> u8 {
        if texto::es_nombre_win32(nombre) {
            if texto::es_nombre_8_3(nombre) { ESPACIO_WIN32_Y_DOS } else { ESPACIO_WIN32 }
        } else {
            ESPACIO_POSIX
        }
    }

    fn referencia_de(&self, f: &Fichero) -> u64 {
        referencia(f.numero, f.secuencia)
    }

    // ---- Creación --------------------------------------------------------

    /// Arma un archivo nuevo (sin guardar) con un nombre en `dir`.
    fn armar_nuevo(&mut self, dir: &Fichero, nombre: &[u16], es_dir: bool, atributos: u32, reanalisis: u32) -> R<(Fichero, Vec<NombreArchivo>)> {
        let (num, seq) = self.asignar_registro()?;
        let mut f = Fichero::nuevo(num, seq, REG_EN_USO | if es_dir { REG_DIRECTORIO } else { 0 });
        let t = self.hora_ntfs();
        f.agregar(Atributo::residente(TIPO_INFO_ESTANDAR, &[], armar_info_estandar([t; 4], atributos, dir.id_seguridad())));
        let mut nombres = match self.nombres_de(&f, dir, nombre) {
            Ok(n) => n,
            Err(e) => {
                let _ = self.liberar_registro(num);
                return Err(e);
            }
        };
        for n in nombres.iter_mut() {
            n.banderas = (atributos & 0xFFFF) | if es_dir { ARCH_DIRECTORIO_INDICE } else { 0 };
            n.reanalisis = reanalisis;
            let mut a = Atributo::residente(TIPO_NOMBRE, &[], armar_nombre(n));
            a.indexado = 1;
            f.agregar(a);
        }
        if es_dir {
            let raiz = raiz_nueva(TIPO_NOMBRE, COLACION_NOMBRE, self.g.tam_indice, self.g.bytes_cluster);
            f.agregar(Atributo::residente(TIPO_RAIZ_INDICE, &NOMBRE_I30, raiz));
        } else {
            f.agregar(Atributo::residente(TIPO_DATOS, &[], Vec::new()));
        }
        Ok((f, nombres))
    }

    /// Agrega los nombres al índice de `dir` y guarda los dos.
    fn publicar(&mut self, dir: &mut Fichero, f: &mut Fichero, nombres: &[NombreArchivo]) -> R<()> {
        self.guardar(f)?;
        let r = self.insertar_nombres(dir, f, nombres).and_then(|_| {
            self.tocar(dir, true);
            self.guardar(dir)
        });
        if let Err(e) = r {
            // No quedó con nombre: se devuelve lo reservado.
            let _ = self.liberar_nodo_sin_nombre(f);
            return Err(e);
        }
        Ok(())
    }

    /// Libera un archivo recién armado que no llegó a tener nombre.
    fn liberar_nodo_sin_nombre(&mut self, f: &Fichero) -> R<()> {
        for a in &f.atributos {
            self.liberar_atributo(a)?;
        }
        for (n, _) in &f.extension {
            self.liberar_registro(*n)?;
        }
        self.liberar_registro(f.numero)
    }

    fn crear_archivo_o_dir(&mut self, directorio: Nodo, nombre: &[u8], es_dir: bool) -> R<Nodo> {
        self.exigir_escritura()?;
        let mut dir = self.cargar_dir(directorio)?;
        let u = self.nombre_a_utf16(nombre)?;
        if self.indice_buscar_nombre(&dir, &u)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        let (mut f, nombres) = self.armar_nuevo(&dir, &u, es_dir, if es_dir { 0 } else { ARCH_ARCHIVO }, 0)?;
        self.publicar(&mut dir, &mut f, &nombres)?;
        Ok(f.numero)
    }

    fn crear_enlace_simbolico(&mut self, directorio: Nodo, nombre: &[u8], destino: &[u8]) -> R<Nodo> {
        self.exigir_escritura()?;
        let reparse = self.reparse.ok_or(ErrorArchivos::NoSoportado)?;
        if destino.is_empty() || destino.len() > MAX_ENLACE_SIMBOLICO || destino.contains(&0) {
            return Err(if destino.len() > MAX_ENLACE_SIMBOLICO { ErrorArchivos::EnlaceLargo } else { ErrorArchivos::ArgumentoInvalido });
        }
        let mut dir = self.cargar_dir(directorio)?;
        let u = self.nombre_a_utf16(nombre)?;
        if self.indice_buscar_nombre(&dir, &u)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        let destino_u = texto::utf8_a_utf16(destino).ok_or(ErrorArchivos::ArgumentoInvalido)?;
        let sust: Vec<u16> = destino_u.iter().map(|&c| if c == b'/' as u16 { b'\\' as u16 } else { c }).collect();
        if sust.len() * 4 + 0x18 > 16 * 1024 {
            return Err(ErrorArchivos::EnlaceLargo);
        }
        let relativo = destino[0] != b'/';
        let largo_bytes = sust.len() * 2;
        let mut rp = vec![0u8; 0x14 + 2 * largo_bytes];
        e32(&mut rp, 0, REANALISIS_SIMBOLICO);
        let resto = (rp.len() - 8) as u16;
        e16(&mut rp, 4, resto);
        e16(&mut rp, 8, 0);
        e16(&mut rp, 10, largo_bytes as u16);
        e16(&mut rp, 12, largo_bytes as u16);
        e16(&mut rp, 14, largo_bytes as u16);
        e32(&mut rp, 16, if relativo { 1 } else { 0 });
        for (i, c) in sust.iter().enumerate() {
            e16(&mut rp, 0x14 + 2 * i, *c);
            e16(&mut rp, 0x14 + largo_bytes + 2 * i, *c);
        }
        let (mut f, nombres) = self.armar_nuevo(&dir, &u, false, ARCH_ARCHIVO | ARCH_REANALISIS, REANALISIS_SIMBOLICO)?;
        f.agregar(Atributo::residente(TIPO_REANALISIS, &[], rp));
        self.guardar(&mut f)?;
        let clave_r = {
            let mut k = vec![0u8; 12];
            e32(&mut k, 0, REANALISIS_SIMBOLICO);
            e64(&mut k, 4, self.referencia_de(&f));
            k
        };
        let r = (|| -> R<()> {
            let mut fr = self.cargar(reparse)?;
            self.indice_insertar(&mut fr, &unidades_ascii("$R"), entrada_vista(&clave_r, &[]))?;
            self.guardar(&mut fr)?;
            self.insertar_nombres(&mut dir, &f, &nombres)?;
            self.tocar(&mut dir, true);
            self.guardar(&mut dir)
        })();
        if let Err(e) = r {
            let _ = self.liberar_nodo_sin_nombre(&f);
            return Err(e);
        }
        Ok(f.numero)
    }

    // ---- Quitar nombres --------------------------------------------------

    /// Índices de los `$FILE_NAME` del archivo que son el nombre `nombre` en
    /// `padre` y su pareja (nombre corto o largo) si la tiene.
    fn atributos_de_nombre(&self, f: &Fichero, padre: u64, nombre: &[u16]) -> Vec<usize> {
        let mut r = Vec::new();
        let todos = f.todos(TIPO_NOMBRE);
        for (k, &i) in todos.iter().enumerate() {
            let n = match f.atributos[i].valor().and_then(|v| leer_nombre(v)) {
                Some(n) => n,
                None => continue,
            };
            if n.padre_numero() != padre || n.nombre != nombre {
                continue;
            }
            r.push(i);
            let pareja_espacio = match n.espacio {
                ESPACIO_WIN32 => Some(ESPACIO_DOS),
                ESPACIO_DOS => Some(ESPACIO_WIN32),
                _ => None,
            };
            if let Some(pe) = pareja_espacio {
                // El nombre largo se guarda seguido del corto: del largo la
                // pareja es el que sigue, del corto es el que lo precede.
                let orden = if n.espacio == ESPACIO_WIN32 { [Some(k + 1), k.checked_sub(1)] } else { [k.checked_sub(1), Some(k + 1)] };
                for &j in orden.iter().flatten().filter_map(|x| todos.get(*x)) {
                    if r.contains(&j) {
                        continue;
                    }
                    if let Some(m) = f.atributos[j].valor().and_then(|v| leer_nombre(v)) {
                        if m.padre_numero() == padre && m.espacio == pe {
                            r.push(j);
                            break;
                        }
                    }
                }
            }
        }
        r
    }

    fn quitar_entrada(&mut self, directorio: Nodo, nombre: &[u8], quitar_dir: bool) -> R<Desenlace> {
        self.exigir_escritura()?;
        let mut dir = self.cargar_dir(directorio)?;
        let u = self.nombre_a_utf16(nombre)?;
        let h = self.indice_buscar_nombre(&dir, &u)?.ok_or(ErrorArchivos::NoExiste)?;
        let n = numero_de(h.referencia);
        if n == directorio || (n < REG_PRIMER_USUARIO && n != REG_RAIZ) {
            return Err(ErrorArchivos::NoExiste);
        }
        let mut f = self.cargar(n)?;
        let tipo = tipo_de(&f);
        let es_dir = tipo == TipoNodo::Directorio;
        if quitar_dir && !es_dir {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        if !quitar_dir && es_dir {
            return Err(ErrorArchivos::EsDirectorio);
        }
        if es_dir && !self.indice_vacio(&f, &NOMBRE_I30)? {
            return Err(ErrorArchivos::DirectorioNoVacio);
        }
        let nombre_hallado = leer_nombre(&h.clave).map(|x| x.nombre).unwrap_or_else(|| u.clone());
        let idxs = self.atributos_de_nombre(&f, directorio, &nombre_hallado);
        if idxs.is_empty() {
            let d = dano("el índice del directorio tiene un nombre que el archivo no tiene", n, 0);
            return Err(self.corrupto(d, "registro MFT", n));
        }
        for &i in &idxs {
            let clave = f.atributos[i].valor().cloned().unwrap_or_default();
            self.indice_quitar(&mut dir, &NOMBRE_I30, &clave, false)?;
        }
        let mut ordenados = idxs.clone();
        ordenados.sort_unstable_by(|a, b| b.cmp(a));
        for i in ordenados {
            f.quitar(i);
        }
        self.tocar(&mut f, false);
        self.guardar(&mut f)?;
        self.tocar(&mut dir, true);
        self.guardar(&mut dir)?;
        let quedan = f.cantidad_nombres() as u32;
        if quedan == 0 && !self.huerfanos.contains(&n) {
            self.huerfanos.push(n);
        }
        self.por_copiar.retain(|&x| x != n);
        Ok(Desenlace { nodo: n, enlaces_restantes: quedan })
    }

    /// Libera de verdad un archivo sin nombres: datos, índices de reanálisis y
    /// de identificadores de objeto, registros de extensión y el propio registro.
    pub(crate) fn liberar_nodo(&mut self, n: Nodo) -> R<()> {
        self.exigir_escritura()?;
        let f = self.cargar(n)?;
        if f.cantidad_nombres() > 0 {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if let (Some(tag), Some(r)) = (f.etiqueta_reanalisis(), self.reparse) {
            let mut k = vec![0u8; 12];
            e32(&mut k, 0, tag);
            e64(&mut k, 4, referencia(n, f.secuencia));
            if let Ok(mut fr) = self.cargar(r) {
                if self.indice_quitar(&mut fr, &unidades_ascii("$R"), &k, false).is_ok() {
                    self.guardar(&mut fr)?;
                }
            }
        }
        if let (Some(i), Some(o)) = (f.buscar_sin_nombre(TIPO_ID_OBJETO), self.idobjeto) {
            if let Some(v) = f.atributos[i].valor() {
                if v.len() >= 16 {
                    let k = v[..16].to_vec();
                    if let Ok(mut fo) = self.cargar(o) {
                        if self.indice_quitar(&mut fo, &unidades_ascii("$O"), &k, false).is_ok() {
                            self.guardar(&mut fo)?;
                        }
                    }
                }
            }
        }
        for a in &f.atributos {
            self.liberar_atributo(a)?;
        }
        if let Some(l) = &f.lista_no_res {
            for r in &l.runs {
                if let Some(c) = r.lcn {
                    self.liberar_clusteres(c, r.largo)?;
                }
            }
        }
        for (e, _) in &f.extension {
            self.liberar_registro(*e)?;
        }
        self.liberar_registro(n)?;
        self.huerfanos.retain(|&x| x != n);
        self.por_copiar.retain(|&x| x != n);
        Ok(())
    }

    // ---- Renombrar -------------------------------------------------------

    fn es_descendiente(&mut self, hijo: Nodo, de: Nodo) -> R<bool> {
        let mut actual = hijo;
        for _ in 0..4096 {
            if actual == de {
                return Ok(true);
            }
            if actual == REG_RAIZ {
                return Ok(false);
            }
            let f = self.cargar(actual)?;
            let padre = f
                .todos(TIPO_NOMBRE)
                .into_iter()
                .filter_map(|i| f.atributos[i].valor().and_then(|v| leer_nombre(v)))
                .map(|n| n.padre_numero())
                .next();
            match padre {
                Some(p) => actual = p,
                None => return Ok(false),
            }
        }
        Err(self.dano_propio("la cadena de directorios padre no termina (¿un ciclo?)", hijo, 0, 0))
    }

    fn renombrar_nodo(&mut self, d_orig: Nodo, n_orig: &[u8], d_dest: Nodo, n_dest: &[u8]) -> R<Option<Desenlace>> {
        self.exigir_escritura()?;
        let mut dir_o = self.cargar_dir(d_orig)?;
        let mut dir_d_aparte = if d_dest != d_orig { Some(self.cargar_dir(d_dest)?) } else { None };
        let uo = self.nombre_a_utf16(n_orig)?;
        let ud = self.nombre_a_utf16(n_dest)?;
        let ho = self.indice_buscar_nombre(&dir_o, &uo)?.ok_or(ErrorArchivos::NoExiste)?;
        let nodo = numero_de(ho.referencia);
        if nodo == d_orig || (nodo < REG_PRIMER_USUARIO && nodo != REG_RAIZ) {
            return Err(ErrorArchivos::NoExiste);
        }
        let hd = {
            let d = dir_d_aparte.as_ref().unwrap_or(&dir_o);
            self.indice_buscar_nombre(d, &ud)?
        };
        if let Some(h) = &hd {
            // El nombre corto de otro archivo no se puede pisar.
            let es_corto = leer_nombre(&h.clave).map(|n| n.espacio == ESPACIO_DOS).unwrap_or(false);
            if es_corto && numero_de(h.referencia) != nodo {
                return Err(ErrorArchivos::YaExiste);
            }
        }
        let mut f = self.cargar(nodo)?;
        let es_dir = tipo_de(&f) == TipoNodo::Directorio;
        let mut reemplazado: Option<Desenlace> = None;
        let nombre_origen_real = leer_nombre(&ho.clave).map(|x| x.nombre).unwrap_or_else(|| uo.clone());
        if let Some(h) = &hd {
            let destino = numero_de(h.referencia);
            if destino == nodo {
                let nombre_dest_real = leer_nombre(&h.clave).map(|x| x.nombre).unwrap_or_else(|| ud.clone());
                let mismo_directorio = d_orig == d_dest;
                if !mismo_directorio || nombre_dest_real == nombre_origen_real && ud == nombre_origen_real {
                    return Ok(None);
                }
                if !(mismo_directorio && texto::comparar_sin_mayusculas(&self.mayus, &ud, &nombre_origen_real) == core::cmp::Ordering::Equal) {
                    // Dos enlaces duros del mismo nodo: no se hace nada.
                    return Ok(None);
                }
                // Solo cambian las mayúsculas: sigue más abajo como un renombrado normal.
            } else {
                if destino == d_dest || (destino < REG_PRIMER_USUARIO && destino != REG_RAIZ) {
                    return Err(ErrorArchivos::Ocupado);
                }
                let fd = self.cargar(destino)?;
                let dest_es_dir = tipo_de(&fd) == TipoNodo::Directorio;
                if es_dir && !dest_es_dir {
                    return Err(ErrorArchivos::NoEsDirectorio);
                }
                if !es_dir && dest_es_dir {
                    return Err(ErrorArchivos::EsDirectorio);
                }
                if dest_es_dir && !self.indice_vacio(&fd, &NOMBRE_I30)? {
                    return Err(ErrorArchivos::DirectorioNoVacio);
                }
            }
        }
        if es_dir && self.es_descendiente(d_dest, nodo)? {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        // El destino que existe se quita primero.
        if let Some(h) = &hd {
            if numero_de(h.referencia) != nodo {
                // Recargar los directorios que `quitar_entrada` va a cambiar.
                drop(dir_d_aparte.take());
                let es_dir_destino = tipo_de(&self.cargar(numero_de(h.referencia))?) == TipoNodo::Directorio;
                let d = self.quitar_entrada(d_dest, n_dest, es_dir_destino)?;
                reemplazado = Some(d);
                dir_o = self.cargar_dir(d_orig)?;
                if d_dest != d_orig {
                    dir_d_aparte = Some(self.cargar_dir(d_dest)?);
                }
                f = self.cargar(nodo)?;
            }
        }
        // Quitar el nombre viejo (y su pareja).
        let idxs = self.atributos_de_nombre(&f, d_orig, &nombre_origen_real);
        if idxs.is_empty() {
            let d = dano("el índice del directorio tiene un nombre que el archivo no tiene", nodo, 0);
            return Err(self.corrupto(d, "registro MFT", nodo));
        }
        let mut vistos_dest = dir_d_aparte.take();
        // Insertar el nuevo nombre primero para no perder el archivo si no hay sitio.
        let nuevos = {
            let d = vistos_dest.as_ref().unwrap_or(&dir_o);
            self.nombres_de(&f, d, &ud)?
        };
        let mismo_dir = d_orig == d_dest;
        // Si cambian solo las mayúsculas en el mismo directorio, primero se quita el viejo.
        if mismo_dir {
            for &i in &idxs {
                let clave = f.atributos[i].valor().cloned().unwrap_or_default();
                self.indice_quitar(&mut dir_o, &NOMBRE_I30, &clave, false)?;
            }
            self.insertar_nombres(&mut dir_o, &f, &nuevos)?;
        } else {
            let d = vistos_dest.as_mut().unwrap();
            self.insertar_nombres(d, &f, &nuevos)?;
            for &i in &idxs {
                let clave = f.atributos[i].valor().cloned().unwrap_or_default();
                self.indice_quitar(&mut dir_o, &NOMBRE_I30, &clave, false)?;
            }
        }
        let mut ordenados = idxs;
        ordenados.sort_unstable_by(|a, b| b.cmp(a));
        for i in ordenados {
            f.quitar(i);
        }
        for n in &nuevos {
            let mut a = Atributo::residente(TIPO_NOMBRE, &[], armar_nombre(n));
            a.indexado = 1;
            f.agregar(a);
        }
        self.tocar(&mut f, false);
        self.guardar(&mut f)?;
        self.tocar(&mut dir_o, true);
        self.guardar(&mut dir_o)?;
        if let Some(mut d) = vistos_dest {
            self.tocar(&mut d, true);
            self.guardar(&mut d)?;
        }
        self.marcar_por_copiar(nodo);
        Ok(reemplazado)
    }

    // ---- Directorio ------------------------------------------------------

    fn nuevo_cursor(&mut self, directorio: Nodo, nombre: Vec<u16>) -> u64 {
        let id = self.siguiente_cursor;
        self.siguiente_cursor += 1;
        self.cursores.push(Cursor { id, directorio, nombre });
        if self.cursores.len() > MAX_CURSORES {
            self.cursores.remove(0);
        }
        id
    }

    fn padre_de(&mut self, f: &Fichero) -> Nodo {
        if f.numero == REG_RAIZ {
            return REG_RAIZ;
        }
        f.todos(TIPO_NOMBRE)
            .into_iter()
            .filter_map(|i| f.atributos[i].valor().and_then(|v| leer_nombre(v)))
            .map(|n| n.padre_numero())
            .next()
            .unwrap_or(REG_RAIZ)
    }

    // ---- Flujos con nombre -----------------------------------------------

    /// Los flujos de datos con nombre de un archivo o directorio.
    pub fn flujos(&mut self, nodo: Nodo) -> R<Vec<InfoFlujo>> {
        let f = self.cargar_nodo(nodo)?;
        let mut r = Vec::new();
        for i in f.todos(TIPO_DATOS) {
            let a = &f.atributos[i];
            if a.nombre.is_empty() {
                continue;
            }
            let mut nombre = Vec::new();
            texto::utf16_a_utf8(&a.nombre, &mut nombre);
            let asignado = match &a.datos {
                Datos::No(n) => n.asignado,
                Datos::Res(_) => 0,
            };
            r.push(InfoFlujo { nombre, tamano: a.tam(), asignado });
        }
        Ok(r)
    }

    fn indice_flujo(&self, f: &Fichero, nombre: &[u8]) -> R<usize> {
        let u = self.nombre_a_utf16_flujo(nombre)?;
        f.buscar(TIPO_DATOS, &u).ok_or(ErrorArchivos::NoExiste)
    }

    fn nombre_a_utf16_flujo(&self, nombre: &[u8]) -> R<Vec<u16>> {
        if nombre.is_empty() || nombre.contains(&0) {
            return Err(ErrorArchivos::NombreInvalido);
        }
        let u = texto::utf8_a_utf16(nombre).ok_or(ErrorArchivos::NombreInvalido)?;
        if u.len() > texto::MAX_UNIDADES_NOMBRE {
            return Err(ErrorArchivos::NombreLargo);
        }
        Ok(u)
    }

    /// Crea un flujo de datos con nombre vacío.
    pub fn crear_flujo(&mut self, nodo: Nodo, nombre: &[u8]) -> R<()> {
        self.exigir_escritura()?;
        let mut f = self.cargar_nodo(nodo)?;
        let u = self.nombre_a_utf16_flujo(nombre)?;
        if f.buscar(TIPO_DATOS, &u).is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        f.agregar(Atributo::residente(TIPO_DATOS, &u, Vec::new()));
        self.tocar(&mut f, false);
        self.guardar(&mut f)
    }

    pub fn leer_flujo(&mut self, nodo: Nodo, nombre: &[u8], posicion: u64, destino: &mut [u8]) -> R<usize> {
        let f = self.cargar_nodo(nodo)?;
        let i = self.indice_flujo(&f, nombre)?;
        let a = f.atributos[i].clone();
        self.leer_atributo(&a, posicion, destino)
    }

    pub fn escribir_flujo(&mut self, nodo: Nodo, nombre: &[u8], posicion: u64, origen: &[u8]) -> R<usize> {
        self.exigir_escritura()?;
        let mut f = self.cargar_nodo(nodo)?;
        let i = self.indice_flujo(&f, nombre)?;
        let n = self.escribir_atributo(&mut f, i, posicion, origen)?;
        self.tocar(&mut f, true);
        self.guardar(&mut f)?;
        Ok(n)
    }

    pub fn truncar_flujo(&mut self, nodo: Nodo, nombre: &[u8], tamano: u64) -> R<()> {
        self.exigir_escritura()?;
        let mut f = self.cargar_nodo(nodo)?;
        let i = self.indice_flujo(&f, nombre)?;
        self.redimensionar_atributo(&mut f, i, tamano, false)?;
        self.tocar(&mut f, true);
        self.guardar(&mut f)
    }

    pub fn borrar_flujo(&mut self, nodo: Nodo, nombre: &[u8]) -> R<()> {
        self.exigir_escritura()?;
        let mut f = self.cargar_nodo(nodo)?;
        let i = self.indice_flujo(&f, nombre)?;
        let a = f.quitar(i);
        self.liberar_atributo(&a)?;
        self.tocar(&mut f, false);
        self.guardar(&mut f)
    }

    /// Crea un archivo comprimido con LZNT1 con ese contenido, de una vez.
    /// Después se lee, se escribe y se cambia de tamaño como cualquier otro
    /// (cada unidad que se toca se descomprime, se cambia y se comprime otra
    /// vez). Cada unidad de compresión (16 clústeres) queda sin asignar si es
    /// toda ceros, sin comprimir si no gana ni un clúster, o comprimida con los
    /// clústeres sobrantes sin asignar.
    pub fn crear_comprimido(&mut self, directorio: Nodo, nombre: &[u8], contenido: &[u8]) -> R<Nodo> {
        self.exigir_escritura()?;
        let mut dir = self.cargar_dir(directorio)?;
        let u = self.nombre_a_utf16(nombre)?;
        if self.indice_buscar_nombre(&dir, &u)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        let cl = self.g.bytes_cluster as u64;
        let unidad_cl = 16u64;
        let unidad_bytes = (unidad_cl * cl) as usize;
        let unidades = (contenido.len() + unidad_bytes - 1) / unidad_bytes;
        let (mut f, nombres) = self.armar_nuevo(&dir, &u, false, ARCH_ARCHIVO | ARCH_COMPRIMIDO, 0)?;
        let mut runs: Vec<crate::ejecuciones::Ejecucion> = Vec::new();
        let r = (|| -> R<()> {
            for k in 0..unidades {
                let desde = k * unidad_bytes;
                let hasta = (desde + unidad_bytes).min(contenido.len());
                let mut unidad = vec![0u8; unidad_bytes];
                unidad[..hasta - desde].copy_from_slice(&contenido[desde..hasta]);
                if unidad.iter().all(|&b| b == 0) {
                    crate::ejecuciones::agregar(&mut runs, None, unidad_cl);
                    continue;
                }
                let comp = crate::lznt1::comprimir(&unidad);
                let (bytes, clusteres) = if (comp.len() as u64 + cl - 1) / cl < unidad_cl {
                    let c = (comp.len() as u64 + cl - 1) / cl;
                    (comp, c)
                } else {
                    (unidad, unidad_cl)
                };
                let cerca = runs.iter().rev().find_map(|r| r.lcn.map(|l| l + r.largo));
                let tramos = self.asignar_clusteres(clusteres, cerca)?;
                let mut tmp: Vec<crate::ejecuciones::Ejecucion> = Vec::new();
                for &(l, c) in &tramos {
                    crate::ejecuciones::agregar(&mut tmp, Some(l), c);
                }
                let mut relleno = bytes;
                relleno.resize((clusteres * cl) as usize, 0);
                self.dev.escribir_runs(&tmp, cl, 0, &relleno)?;
                for &(l, c) in &tramos {
                    crate::ejecuciones::agregar(&mut runs, Some(l), c);
                }
                if clusteres < unidad_cl {
                    crate::ejecuciones::agregar(&mut runs, None, unidad_cl - clusteres);
                }
            }
            Ok(())
        })();
        if let Err(e) = r {
            for x in &runs {
                if let Some(l) = x.lcn {
                    let _ = self.liberar_clusteres(l, x.largo);
                }
            }
            let _ = self.liberar_nodo_sin_nombre(&f);
            return Err(e);
        }
        let asignado = unidades as u64 * unidad_cl * cl;
        let ocupado = crate::ejecuciones::clusteres_asignados(&runs) * cl;
        if let Some(i) = f.datos_sin_nombre() {
            f.quitar(i);
        }
        if contenido.is_empty() {
            f.agregar(Atributo::residente(TIPO_DATOS, &[], Vec::new()));
        } else {
            f.agregar(Atributo {
                tipo: TIPO_DATOS,
                nombre: Vec::new(),
                banderas: ATR_COMPRIMIDO,
                id: 0,
                indexado: 0,
                datos: Datos::No(NoRes {
                    runs,
                    asignado,
                    real: contenido.len() as u64,
                    inicializado: contenido.len() as u64,
                    comprimido: ocupado,
                    unidad: 4,
                }),
            });
        }
        self.publicar(&mut dir, &mut f, &nombres)?;
        self.marcar_por_copiar(f.numero);
        Ok(f.numero)
    }

    /// Todos los nombres de un nodo, con los cortos (DOS) incluidos.
    pub fn nombres_ntfs(&mut self, nodo: Nodo) -> R<Vec<NombreNtfs>> {
        let f = self.cargar_nodo(nodo)?;
        let mut v = Vec::new();
        for i in f.todos(TIPO_NOMBRE) {
            if let Some(n) = f.atributos[i].valor().and_then(|x| leer_nombre(x)) {
                let mut u8s = Vec::new();
                texto::utf16_a_utf8(&n.nombre, &mut u8s);
                v.push(NombreNtfs { padre: n.padre_numero(), nombre: u8s, espacio: n.espacio });
            }
        }
        Ok(v)
    }

    /// Lo propio de NTFS de un nodo.
    pub fn info_ntfs(&mut self, nodo: Nodo) -> R<InfoNtfs> {
        let f = self.cargar_nodo(nodo)?;
        let d = f.datos_sin_nombre().map(|i| f.atributos[i].banderas).unwrap_or(0);
        Ok(InfoNtfs {
            atributos_windows: f.atributos_archivo(),
            cifrado: d & ATR_CIFRADO != 0 || f.atributos_archivo() & ARCH_CIFRADO != 0,
            comprimido: d & ATR_COMPRIMIDO != 0,
            disperso: d & ATR_DISPERSO != 0,
            reanalisis: f.etiqueta_reanalisis(),
            id_seguridad: f.id_seguridad(),
            secuencia: f.secuencia,
        })
    }

    /// Pone o quita atributos de Windows (oculto, de sistema, de solo lectura…).
    pub fn cambiar_atributos_windows(&mut self, nodo: Nodo, poner: u32, quitar: u32) -> R<()> {
        self.exigir_escritura()?;
        let mut f = self.cargar_nodo(nodo)?;
        let seguros = ARCH_SOLO_LECTURA | ARCH_OCULTO | ARCH_SISTEMA | ARCH_ARCHIVO;
        let a = f.atributos_archivo();
        f.poner_atributos_archivo((a | (poner & seguros)) & !(quitar & seguros));
        self.tocar(&mut f, false);
        self.guardar(&mut f)?;
        self.marcar_por_copiar(nodo);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Funciones sueltas
// ---------------------------------------------------------------------------

/// Qué es un archivo para la interfaz.
pub(crate) fn tipo_de(f: &Fichero) -> TipoNodo {
    match f.etiqueta_reanalisis() {
        Some(REANALISIS_SIMBOLICO) | Some(REANALISIS_UNION) => TipoNodo::EnlaceSimbolico,
        _ => {
            if f.es_directorio() {
                TipoNodo::Directorio
            } else {
                TipoNodo::Archivo
            }
        }
    }
}

/// El destino de un enlace simbólico o de unión, en UTF-8 con `/`.
pub(crate) fn destino_simbolico(f: &Fichero) -> Option<Vec<u8>> {
    let i = f.buscar_sin_nombre(TIPO_REANALISIS)?;
    let v = f.atributos[i].valor()?;
    if v.len() < 0x10 {
        return None;
    }
    let tag = l32(v, 0);
    let base = match tag {
        REANALISIS_SIMBOLICO if v.len() >= 0x14 => 0x14,
        REANALISIS_UNION => 0x10,
        _ => return None,
    };
    let mut off = l16(v, 8) as usize;
    let mut largo = l16(v, 10) as usize;
    if largo == 0 {
        off = l16(v, 12) as usize;
        largo = l16(v, 14) as usize;
    }
    if base + off + largo > v.len() {
        return None;
    }
    let mut u = unidades(v, base + off, largo / 2);
    if u.len() >= 4 && u[..4] == [b'\\' as u16, b'?' as u16, b'?' as u16, b'\\' as u16] {
        u.drain(..4);
    }
    for c in u.iter_mut() {
        if *c == b'\\' as u16 {
            *c = b'/' as u16;
        }
    }
    if u.len() > 1 && u[u.len() - 1] == b'/' as u16 {
        u.pop();
    }
    let mut r = Vec::new();
    texto::utf16_a_utf8(&u, &mut r);
    Some(r)
}

// ---------------------------------------------------------------------------
// La interfaz general
// ---------------------------------------------------------------------------

impl<B: AparatoBloques> SistemaArchivos for Volumen<B> {
    fn raiz(&self) -> Nodo {
        REG_RAIZ
    }

    fn capacidades(&self) -> Capacidades {
        let mut c = Capacidades::ENLACES_DUROS
            | Capacidades::TIEMPO_CREACION
            | Capacidades::TIEMPO_ACCESO
            | Capacidades::TIEMPOS_FINOS
            | Capacidades::BORRAR_ABIERTOS
            | Capacidades::HUECOS
            | Capacidades::RENOMBRAR_ATOMICO
            | Capacidades::PRESERVA_MAYUSCULAS;
        if self.reparse.is_some() {
            c = c | Capacidades::ENLACES_SIMBOLICOS;
        }
        c
    }

    fn info_volumen(&mut self) -> R<InfoVolumen> {
        let libres = self.clusteres_libres()?;
        let nodos_libres = self.registros_libres()?;
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&self.g.serie.to_le_bytes());
        Ok(InfoVolumen {
            formato: "ntfs",
            tamano_bloque: self.g.bytes_cluster,
            bloques_totales: self.g.total_clusteres,
            bloques_libres: libres,
            bloques_disponibles: libres,
            nodos_totales: self.registros_totales(),
            nodos_libres,
            nombre_maximo: 3 * texto::MAX_UNIDADES_NOMBRE as u32,
            tamano_maximo_archivo: TAMANO_MAXIMO,
            solo_lectura: self.solo_lectura,
            identificador: Some(id),
            etiqueta: if self.etiqueta.es_vacia() { None } else { Some(self.etiqueta) },
        })
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    fn poner_hora(&mut self, ahora: Tiempo) {
        self.ahora = ahora;
    }

    fn vaciar(&mut self) -> R<()> {
        if self.solo_lectura {
            return Ok(());
        }
        self.sincronizar_nombres()?;
        self.vaciar_aparato()
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> R<Nodo> {
        let dir = self.cargar_dir(directorio)?;
        if nombre == b"." {
            return Ok(directorio);
        }
        if nombre == b".." {
            return Ok(self.padre_de(&dir));
        }
        if nombre.is_empty() || nombre.contains(&b'/') || nombre.contains(&0) {
            return Err(ErrorArchivos::NombreInvalido);
        }
        let u = match texto::utf8_a_utf16(nombre) {
            Some(u) if u.len() <= texto::MAX_UNIDADES_NOMBRE => u,
            Some(_) => return Err(ErrorArchivos::NoExiste),
            None => return Err(ErrorArchivos::NombreInvalido),
        };
        match self.indice_buscar_nombre(&dir, &u)? {
            Some(h) => {
                let n = numero_de(h.referencia);
                if n == directorio || (n < REG_PRIMER_USUARIO && n != REG_RAIZ) {
                    return Err(ErrorArchivos::NoExiste);
                }
                Ok(n)
            }
            None => Err(ErrorArchivos::NoExiste),
        }
    }

    fn atributos(&mut self, nodo: Nodo) -> R<Atributos> {
        let f = self.cargar_nodo(nodo)?;
        self.atributos_completos(&f)
    }

    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> R<usize> {
        let f = self.cargar_nodo(nodo)?;
        if tipo_de(&f) != TipoNodo::EnlaceSimbolico {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let d = destino_simbolico(&f).ok_or(ErrorArchivos::NoSoportado)?;
        let n = d.len().min(destino.len());
        destino[..n].copy_from_slice(&d[..n]);
        Ok(d.len())
    }

    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> R<LecturaDirectorio> {
        let f = self.cargar_dir(directorio)?;
        let mut entregadas = 0u32;
        let mut actual = posicion;
        if actual == POSICION_FIN {
            return Ok(LecturaDirectorio { siguiente: POSICION_FIN, termino: true, entregadas: 0 });
        }
        if actual == 0 {
            if !entrega(EntradaDirectorio { nodo: directorio, tipo: TipoNodo::Directorio, nombre: b"." }) {
                return Ok(LecturaDirectorio { siguiente: 0, termino: false, entregadas });
            }
            entregadas += 1;
            actual = 1;
        }
        if actual == 1 {
            let padre = self.padre_de(&f);
            if !entrega(EntradaDirectorio { nodo: padre, tipo: TipoNodo::Directorio, nombre: b".." }) {
                return Ok(LecturaDirectorio { siguiente: 1, termino: false, entregadas });
            }
            entregadas += 1;
            actual = 2;
        }
        let desde: Option<Vec<u8>> = if actual >= 3 {
            match self.cursores.iter().find(|c| c.id == actual && c.directorio == directorio) {
                Some(c) => Some(clave_de_nombre(&c.nombre)),
                None => return Err(ErrorArchivos::ArgumentoInvalido),
            }
        } else if actual == 2 {
            None
        } else {
            return Err(ErrorArchivos::ArgumentoInvalido);
        };
        let ctx = self.ctx_indice(&f, &NOMBRE_I30)?;
        let mut rec = self.iniciar_recorrido(&f, &ctx, desde.as_deref())?;
        let mut ultimo: Option<Vec<u16>> = None;
        let mut buf_nombre: Vec<u8> = Vec::new();
        loop {
            let bytes = match self.siguiente_entrada(&f, &ctx, &mut rec)? {
                Some(b) => b,
                None => return Ok(LecturaDirectorio { siguiente: POSICION_FIN, termino: true, entregadas }),
            };
            let referencia_e = l64(&bytes, 0);
            let clave_largo = l16(&bytes, 0xA) as usize;
            let clave = match bytes.get(0x10..0x10 + clave_largo) {
                Some(c) => c,
                None => continue,
            };
            let n = match leer_nombre(clave) {
                Some(n) => n,
                None => continue,
            };
            let num = numero_de(referencia_e);
            if n.espacio == ESPACIO_DOS || num == directorio || (num < REG_PRIMER_USUARIO && num != REG_RAIZ) {
                continue;
            }
            let tipo = if n.banderas & ARCH_REANALISIS != 0 && matches!(n.reanalisis, REANALISIS_SIMBOLICO | REANALISIS_UNION) {
                TipoNodo::EnlaceSimbolico
            } else if n.banderas & ARCH_DIRECTORIO_INDICE != 0 {
                TipoNodo::Directorio
            } else {
                TipoNodo::Archivo
            };
            buf_nombre.clear();
            texto::utf16_a_utf8(&n.nombre, &mut buf_nombre);
            if !entrega(EntradaDirectorio { nodo: num, tipo, nombre: &buf_nombre }) {
                let siguiente = match ultimo {
                    Some(u) => self.nuevo_cursor(directorio, u),
                    None => actual,
                };
                return Ok(LecturaDirectorio { siguiente, termino: false, entregadas });
            }
            entregadas += 1;
            ultimo = Some(n.nombre);
        }
    }

    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> R<usize> {
        let f = self.cargar_nodo(nodo)?;
        match tipo_de(&f) {
            TipoNodo::Directorio => return Err(ErrorArchivos::EsDirectorio),
            TipoNodo::EnlaceSimbolico => return Err(ErrorArchivos::ArgumentoInvalido),
            _ => {}
        }
        let i = match f.datos_sin_nombre() {
            Some(i) => i,
            None => return Ok(0),
        };
        let a = f.atributos[i].clone();
        let n = self.leer_atributo(&a, posicion, destino)?;
        if !self.solo_lectura && !self.opciones.no_actualizar_acceso && n > 0 {
            let mut f = f;
            let t = f.tiempos();
            let viejo = texto::de_ntfs(t[3]);
            let reciente = texto::de_ntfs(t[1].max(t[2]));
            if viejo < reciente || self.ahora.segundos - viejo.segundos >= SEGUNDOS_ACCESO {
                if let Some(v) = f.info_mut() {
                    e64(v, 0x18, self.hora_ntfs());
                }
                self.guardar(&mut f)?;
                self.marcar_por_copiar(nodo);
            }
        }
        Ok(n)
    }

    fn escribir(&mut self, nodo: Nodo, posicion: u64, origen: &[u8]) -> R<usize> {
        self.exigir_escritura()?;
        let mut f = self.cargar_nodo(nodo)?;
        match tipo_de(&f) {
            TipoNodo::Directorio => return Err(ErrorArchivos::EsDirectorio),
            TipoNodo::EnlaceSimbolico => return Err(ErrorArchivos::ArgumentoInvalido),
            _ => {}
        }
        if posicion.checked_add(origen.len() as u64).map(|f| f > TAMANO_MAXIMO).unwrap_or(true) {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        let i = match f.datos_sin_nombre() {
            Some(i) => i,
            None => f.agregar(Atributo::residente(TIPO_DATOS, &[], Vec::new())),
        };
        let n = self.escribir_atributo(&mut f, i, posicion, origen)?;
        if n > 0 {
            self.tocar(&mut f, true);
            self.guardar(&mut f)?;
            self.marcar_por_copiar(nodo);
        }
        Ok(n)
    }

    fn truncar(&mut self, nodo: Nodo, tamano: u64) -> R<()> {
        self.exigir_escritura()?;
        let mut f = self.cargar_nodo(nodo)?;
        match tipo_de(&f) {
            TipoNodo::Directorio => return Err(ErrorArchivos::EsDirectorio),
            TipoNodo::EnlaceSimbolico => return Err(ErrorArchivos::ArgumentoInvalido),
            _ => {}
        }
        if tamano > TAMANO_MAXIMO {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        let i = match f.datos_sin_nombre() {
            Some(i) => i,
            None => f.agregar(Atributo::residente(TIPO_DATOS, &[], Vec::new())),
        };
        self.redimensionar_atributo(&mut f, i, tamano, false)?;
        self.tocar(&mut f, true);
        self.guardar(&mut f)?;
        self.marcar_por_copiar(nodo);
        Ok(())
    }

    fn cambiar_atributos(&mut self, nodo: Nodo, cambios: &Cambios) -> R<Atributos> {
        self.exigir_escritura()?;
        let mut f = self.cargar_nodo(nodo)?;
        let actual = self.atributos_de(&f);
        // Todo o nada: lo que no se puede guardar solo se acepta si ya vale eso.
        if let Some(p) = cambios.permisos {
            if p != actual.permisos {
                return Err(ErrorArchivos::NoSoportado);
            }
        }
        if let Some(d) = cambios.dueno {
            if d != actual.dueno {
                return Err(ErrorArchivos::NoSoportado);
            }
        }
        if let Some(g) = cambios.grupo {
            if g != actual.grupo {
                return Err(ErrorArchivos::NoSoportado);
            }
        }
        for t in [cambios.acceso, cambios.modificacion, cambios.cambio, cambios.creacion].into_iter().flatten() {
            if !t.es_valido() {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
        }
        if let Some(t) = cambios.tamano {
            self.truncar(nodo, t)?;
            f = self.cargar_nodo(nodo)?;
        }
        let ahora = self.hora_ntfs();
        if let Some(v) = f.info_mut() {
            if let Some(t) = cambios.creacion {
                e64(v, 0, texto::a_ntfs(t));
            }
            if let Some(t) = cambios.modificacion {
                e64(v, 8, texto::a_ntfs(t));
            }
            if let Some(t) = cambios.acceso {
                e64(v, 0x18, texto::a_ntfs(t));
            }
            match cambios.cambio {
                Some(t) => e64(v, 0x10, texto::a_ntfs(t)),
                None => e64(v, 0x10, ahora),
            }
        }
        self.guardar(&mut f)?;
        self.marcar_por_copiar(nodo);
        self.atributos_completos(&f)
    }

    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> R<Nodo> {
        match nuevo.tipo {
            TipoNodo::Archivo => self.crear_archivo_o_dir(directorio, nombre, false),
            TipoNodo::Directorio => self.crear_archivo_o_dir(directorio, nombre, true),
            TipoNodo::EnlaceSimbolico => Err(ErrorArchivos::ArgumentoInvalido),
            _ => Err(ErrorArchivos::NoSoportado),
        }
    }

    fn crear_simbolico(&mut self, directorio: Nodo, nombre: &[u8], destino: &[u8], _dueno: u32, _grupo: u32) -> R<Nodo> {
        self.crear_enlace_simbolico(directorio, nombre, destino)
    }

    fn enlazar(&mut self, directorio: Nodo, nombre: &[u8], nodo: Nodo) -> R<()> {
        self.exigir_escritura()?;
        let mut f = self.cargar_nodo(nodo)?;
        if f.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        let mut dir = self.cargar_dir(directorio)?;
        let u = self.nombre_a_utf16(nombre)?;
        if self.indice_buscar_nombre(&dir, &u)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        if f.cantidad_nombres() >= MAX_ENLACES {
            return Err(ErrorArchivos::DemasiadosEnlaces);
        }
        if f.cantidad_nombres() == 0 {
            // Un huérfano no vuelve a tener nombre.
            return Err(ErrorArchivos::NodoInvalido);
        }
        let nombres = self.nombres_de(&f, &dir, &u)?;
        for n in &nombres {
            let mut a = Atributo::residente(TIPO_NOMBRE, &[], armar_nombre(n));
            a.indexado = 1;
            f.agregar(a);
        }
        self.tocar(&mut f, false);
        self.guardar(&mut f)?;
        if let Err(err) = self.insertar_nombres(&mut dir, &f, &nombres) {
            let mut f2 = self.cargar(nodo)?;
            for _ in 0..nombres.len() {
                if let Some(i) = f2.todos(TIPO_NOMBRE).into_iter().rev().next() {
                    f2.quitar(i);
                }
            }
            let _ = self.guardar(&mut f2);
            return Err(err);
        }
        self.tocar(&mut dir, true);
        self.guardar(&mut dir)?;
        self.marcar_por_copiar(nodo);
        Ok(())
    }

    fn desenlazar(&mut self, directorio: Nodo, nombre: &[u8]) -> R<Desenlace> {
        self.quitar_entrada(directorio, nombre, false)
    }

    fn quitar_directorio(&mut self, directorio: Nodo, nombre: &[u8]) -> R<Desenlace> {
        self.quitar_entrada(directorio, nombre, true)
    }

    fn renombrar(
        &mut self,
        directorio_origen: Nodo,
        nombre_origen: &[u8],
        directorio_destino: Nodo,
        nombre_destino: &[u8],
    ) -> R<Option<Desenlace>> {
        self.renombrar_nodo(directorio_origen, nombre_origen, directorio_destino, nombre_destino)
    }

    fn liberar(&mut self, nodo: Nodo) -> R<()> {
        self.exigir_escritura()?;
        if !self.huerfanos.contains(&nodo) {
            let f = self.cargar_nodo(nodo);
            return match f {
                Ok(f) if f.cantidad_nombres() > 0 => Err(ErrorArchivos::ArgumentoInvalido),
                _ => Err(ErrorArchivos::NodoInvalido),
            };
        }
        self.liberar_nodo(nodo)
    }
}
