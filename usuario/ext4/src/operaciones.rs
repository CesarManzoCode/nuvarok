//! Las operaciones de `SistemaArchivos`, una por una, sobre las piezas de
//! abajo. Cada operación que modifica corre dentro de `atomico`: o queda
//! entera en la transacción o el volumen vuelve a como estaba.
//!
//! Orden de comprobaciones de las operaciones que modifican: primero que los
//! nodos existan (`NodoInvalido`), después el montaje de solo lectura, y
//! recién entonces nombres, tipos y demás.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{
    comprobar_nombre, Atributos, Cambios, Desenlace, ErrorArchivos, NodoNuevo, Permisos, TipoNodo, MAX_ENLACE_SIMBOLICO,
};
use comun::bloques::AparatoBloques;

use crate::directorio::ClaseBloque;
use crate::extents::Mapeo;
use crate::formato::*;
use crate::volumen::{R, Volumen};

impl<B: AparatoBloques> Volumen<B> {
    fn exigir_escritura(&self) -> R<()> {
        if self.solo_lectura { Err(ErrorArchivos::SoloLectura) } else { Ok(()) }
    }

    fn comprobar_nombre_ext4(&self, nombre: &[u8]) -> R<()> {
        comprobar_nombre(nombre)?;
        if nombre.len() > MAX_NOMBRE_EXT4 {
            return Err(ErrorArchivos::NombreLargo);
        }
        Ok(())
    }

    fn directorio_valido(&mut self, d: u64) -> R<Inodo> {
        let n = self.numero_de(d)?;
        let ino = self.nodo_vivo(n)?;
        Ok(ino)
    }

    /// Un directorio donde se puede agregar o quitar (existe y no fue borrado).
    fn exigir_directorio(&self, dir: &Inodo) -> R<()> {
        if !dir.es_directorio() {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        if dir.enlaces() == 0 {
            return Err(ErrorArchivos::NoExiste);
        }
        Ok(())
    }

    fn enlaces_dir_mas(&self, dir: &mut Inodo) -> R<()> {
        let n = dir.enlaces();
        if n == 1 {
            return Ok(());
        }
        if n >= MAX_ENLACES {
            if self.r.enlaces_dir {
                dir.poner_enlaces(1);
                return Ok(());
            }
            return Err(ErrorArchivos::DemasiadosEnlaces);
        }
        dir.poner_enlaces(n + 1);
        Ok(())
    }

    fn enlaces_dir_menos(&self, dir: &mut Inodo) {
        let n = dir.enlaces();
        if n > 2 {
            dir.poner_enlaces(n - 1);
        }
    }

    // -----------------------------------------------------------------------
    // Consulta
    // -----------------------------------------------------------------------

    pub(crate) fn op_buscar(&mut self, directorio: u64, nombre: &[u8]) -> R<u64> {
        let dir = self.directorio_valido(directorio)?;
        if !dir.es_directorio() {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        if nombre.is_empty() || nombre.len() > MAX_NOMBRE_EXT4 {
            return Err(ErrorArchivos::NoExiste);
        }
        match self.dir_buscar(&dir, nombre)? {
            Some((n, _)) => {
                if n == 0 || n > self.g.inodos {
                    return Err(self.dano("entrada de directorio con un nodo fuera de rango", n as u64, self.g.inodos as u64, n as u64));
                }
                Ok(n as u64)
            }
            None => Err(ErrorArchivos::NoExiste),
        }
    }

    pub(crate) fn op_atributos(&mut self, nodo: u64) -> R<Atributos> {
        let ino = self.directorio_valido(nodo)?;
        Ok(self.atributos_de(&ino))
    }

    pub(crate) fn op_leer_simbolico(&mut self, nodo: u64, destino: &mut [u8]) -> R<usize> {
        let ino = self.directorio_valido(nodo)?;
        if !ino.es_enlace() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let tam = ino.tamano(false) as usize;
        if tam > MAX_ENLACE_SIMBOLICO.max(self.tb) {
            return Err(self.dano("tamaño de un enlace simbólico", ino.num as u64, MAX_ENLACE_SIMBOLICO as u64, tam as u64));
        }
        let texto: Vec<u8> = if self.simbolico_rapido(&ino) {
            if tam > ino::LARGO_BLOQUE {
                return Err(self.dano("enlace simbólico rápido demasiado largo", ino.num as u64, ino::LARGO_BLOQUE as u64, tam as u64));
            }
            ino.bloque()[..tam].to_vec()
        } else {
            let mut v = vec![0u8; tam];
            let n = self.leer_contenido(&ino, 0, &mut v)?;
            v.truncate(n);
            v
        };
        let n = texto.len().min(destino.len());
        destino[..n].copy_from_slice(&texto[..n]);
        Ok(texto.len())
    }

    pub(crate) fn op_leer(&mut self, nodo: u64, pos: u64, destino: &mut [u8]) -> R<usize> {
        let mut ino = self.directorio_valido(nodo)?;
        if ino.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        let n = self.leer_contenido(&ino, pos, destino)?;
        if n > 0 {
            self.tocar_acceso(&mut ino)?;
        }
        Ok(n)
    }

    /// `SistemaArchivos::datos_desde`. No hay asignación diferida: lo escrito
    /// ya está en el mapa, así que un extent sin inicializar es hueco.
    pub(crate) fn op_datos_desde(&mut self, nodo: u64, desde: u64) -> R<Option<(u64, u64)>> {
        let ino = self.directorio_valido(nodo)?;
        if ino.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        let tam = ino.tamano(self.r.dir_grande);
        if desde >= tam {
            return Ok(None);
        }
        if self.es_en_linea(&ino) || !self.tiene_mapa(&ino) {
            return Ok(Some((desde, tam)));
        }
        let tb = self.tb as u64;
        let fin = tam.div_ceil(tb);
        let mut lb = desde / tb;
        let mut inicio = None;
        while lb < fin {
            match self.mapear(&ino, lb, fin - lb)? {
                Mapeo::Mapeado { cantidad, sin_iniciar: false, .. } => {
                    inicio.get_or_insert(lb);
                    lb += cantidad.max(1);
                }
                _ if inicio.is_some() => break,
                Mapeo::Mapeado { cantidad, .. } => lb += cantidad.max(1),
                Mapeo::Hueco { hasta } => lb = hasta.max(lb + 1),
            }
        }
        Ok(inicio.map(|a| ((a * tb).max(desde), lb.saturating_mul(tb).min(tam))))
    }

    // -----------------------------------------------------------------------
    // Escritura de contenido
    // -----------------------------------------------------------------------

    pub(crate) fn op_escribir(&mut self, nodo: u64, pos: u64, origen: &[u8]) -> R<usize> {
        let ino = self.directorio_valido(nodo)?;
        self.exigir_escritura()?;
        if ino.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        if !ino.es_regular() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if origen.is_empty() {
            return Ok(0);
        }
        let fin = match pos.checked_add(origen.len() as u64) {
            Some(f) if f <= self.tamano_maximo() => f,
            _ => return Err(ErrorArchivos::ArchivoGrande),
        };
        let _ = fin;
        self.atomico(|s| {
            let mut ino = s.nodo_vivo(ino.num)?;
            if s.es_en_linea(&ino) {
                if s.escribir_en_linea(&mut ino, pos, origen)? {
                    s.marcar_modificado(&mut ino);
                    s.escribir_inodo(&ino)?;
                    return Ok(origen.len());
                }
                s.expandir_archivo_en_linea(&mut ino)?;
            }
            let escrito = match s.escribir_contenido(&mut ino, pos, origen) {
                Ok(n) => n,
                Err(e) => {
                    return Err(e);
                }
            };
            if escrito == 0 {
                return Err(ErrorArchivos::SinEspacio);
            }
            s.marcar_modificado(&mut ino);
            s.escribir_inodo(&ino)?;
            Ok(escrito)
        })
    }

    pub(crate) fn op_truncar(&mut self, nodo: u64, tamano: u64) -> R<()> {
        let ino = self.directorio_valido(nodo)?;
        self.exigir_escritura()?;
        if ino.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        if !ino.es_regular() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if tamano > self.tamano_maximo() {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        self.atomico(|s| {
            let mut ino = s.nodo_vivo(ino.num)?;
            s.truncar_contenido_interno(&mut ino, tamano)?;
            s.marcar_modificado(&mut ino);
            s.escribir_inodo(&ino)
        })
    }

    // -----------------------------------------------------------------------
    // Atributos
    // -----------------------------------------------------------------------

    pub(crate) fn op_cambiar_atributos(&mut self, nodo: u64, c: &Cambios) -> R<Atributos> {
        let ino = self.directorio_valido(nodo)?;
        self.exigir_escritura()?;
        if let Some(t) = c.tamano {
            if ino.es_directorio() {
                return Err(ErrorArchivos::EsDirectorio);
            }
            if !ino.es_regular() {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
            if t > self.tamano_maximo() {
                return Err(ErrorArchivos::ArchivoGrande);
            }
        }
        for t in [c.acceso, c.modificacion, c.cambio, c.creacion].into_iter().flatten() {
            if !t.es_valido() {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
        }
        if let Some(cr) = c.creacion {
            if !ino.tiene_creacion() && cr != ino.cambio() {
                return Err(ErrorArchivos::NoSoportado);
            }
        }
        self.atomico(|s| {
            let mut ino = s.nodo_vivo(ino.num)?;
            if let Some(p) = c.permisos {
                let modo = (ino.modo() & MODO_TIPO) | (p.bits() & 0o7777);
                ino.poner_modo(modo);
            }
            if let Some(u) = c.dueno {
                ino.poner_uid(u);
            }
            if let Some(g) = c.grupo {
                ino.poner_gid(g);
            }
            let mut tocar_tiempos = false;
            if let Some(t) = c.tamano {
                if t != ino.tamano(s.r.dir_grande) {
                    s.truncar_contenido_interno(&mut ino, t)?;
                    tocar_tiempos = true;
                }
            }
            if tocar_tiempos {
                s.marcar_modificado(&mut ino);
            } else {
                let ahora = s.hora;
                ino.poner_cambio(ahora);
            }
            if let Some(t) = c.acceso {
                ino.poner_acceso(t);
            }
            if let Some(t) = c.modificacion {
                ino.poner_modificacion(t);
            }
            if let Some(t) = c.creacion {
                ino.poner_creacion(t);
            }
            if let Some(t) = c.cambio {
                ino.poner_cambio(t);
            }
            s.escribir_inodo(&ino)?;
            Ok(s.atributos_de(&ino))
        })
    }

    // -----------------------------------------------------------------------
    // Nombres
    // -----------------------------------------------------------------------

    /// Llena un directorio nuevo con `.` y `..`.
    pub(crate) fn dir_inicializar(&mut self, nuevo: &mut Inodo, padre: u32) -> R<()> {
        if self.es_en_linea(nuevo) {
            return self.dir_iniciar_en_linea(nuevo, padre);
        }
        let (_lb, pb) = self.dir_agregar_bloque(nuevo)?;
        let mut d = self.hoja_vacia();
        let lim = self.limite_hoja();
        crate::directorio::poner_ent(&mut d, 0, nuevo.num, 12, b".", FT_DIRECTORIO, self.tb);
        crate::directorio::poner_ent(&mut d, 12, padre, lim - 12, b"..", FT_DIRECTORIO, self.tb);
        self.dir_guardar(nuevo, pb, d, ClaseBloque::Hoja);
        Ok(())
    }

    pub(crate) fn op_crear(&mut self, directorio: u64, nombre: &[u8], nuevo: &NodoNuevo) -> R<u64> {
        let dir0 = self.directorio_valido(directorio)?;
        self.exigir_escritura()?;
        if nuevo.tipo == TipoNodo::EnlaceSimbolico {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if nuevo.tipo.es_aparato() != nuevo.aparato.is_some() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        self.exigir_directorio(&dir0)?;
        self.comprobar_nombre_ext4(nombre)?;
        let tipo = nuevo.tipo;
        self.atomico(|s| {
            let mut dir = s.nodo_vivo(dir0.num)?;
            if s.dir_buscar(&dir, nombre)?.is_some() {
                return Err(ErrorArchivos::YaExiste);
            }
            if tipo == TipoNodo::Directorio {
                s.enlaces_dir_mas(&mut dir)?;
            }
            let mut ino = s.crear_nodo_base(dir.num, tipo, nuevo.permisos, nuevo.dueno, nuevo.grupo)?;
            if let Some(a) = nuevo.aparato {
                s.codificar_aparato(&mut ino, a);
            }
            if tipo == TipoNodo::Directorio {
                s.dir_inicializar(&mut ino, dir.num)?;
            }
            let ft = s.ft_de(tipo);
            s.dir_agregar(&mut dir, nombre, ino.num, ft)?;
            s.marcar_modificado(&mut dir);
            s.escribir_inodo(&ino)?;
            s.escribir_inodo(&dir)?;
            Ok(ino.num as u64)
        })
    }

    pub(crate) fn op_crear_simbolico(
        &mut self,
        directorio: u64,
        nombre: &[u8],
        destino: &[u8],
        dueno: u32,
        grupo: u32,
    ) -> R<u64> {
        let dir0 = self.directorio_valido(directorio)?;
        self.exigir_escritura()?;
        self.exigir_directorio(&dir0)?;
        self.comprobar_nombre_ext4(nombre)?;
        if destino.is_empty() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if destino.len() > MAX_ENLACE_SIMBOLICO || destino.len() >= self.tb {
            return Err(ErrorArchivos::EnlaceLargo);
        }
        self.atomico(|s| {
            let mut dir = s.nodo_vivo(dir0.num)?;
            if s.dir_buscar(&dir, nombre)?.is_some() {
                return Err(ErrorArchivos::YaExiste);
            }
            let mut ino = s.crear_nodo_base(dir.num, TipoNodo::EnlaceSimbolico, Permisos::RWX, dueno, grupo)?;
            if destino.len() < ino::LARGO_BLOQUE {
                ino.bloque_mut()[..destino.len()].copy_from_slice(destino);
            } else {
                if s.r.extents {
                    ino.poner_banderas(ino.banderas() | FLAG_EXTENTS);
                    s.ext_iniciar_raiz(&mut ino);
                }
                let (pb, _) = s.asignar_rango(&mut ino, 0, 1)?;
                let mut b = vec![0u8; s.tb];
                b[..destino.len()].copy_from_slice(destino);
                s.poner_meta(pb, b);
            }
            ino.poner_tamano(destino.len() as u64);
            let ft = s.ft_de(TipoNodo::EnlaceSimbolico);
            s.dir_agregar(&mut dir, nombre, ino.num, ft)?;
            s.marcar_modificado(&mut dir);
            s.escribir_inodo(&ino)?;
            s.escribir_inodo(&dir)?;
            Ok(ino.num as u64)
        })
    }

    pub(crate) fn op_enlazar(&mut self, directorio: u64, nombre: &[u8], nodo: u64) -> R<()> {
        let dir0 = self.directorio_valido(directorio)?;
        let obj0 = self.directorio_valido(nodo)?;
        self.exigir_escritura()?;
        self.exigir_directorio(&dir0)?;
        if obj0.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        self.comprobar_nombre_ext4(nombre)?;
        if obj0.enlaces() >= MAX_ENLACES {
            return Err(ErrorArchivos::DemasiadosEnlaces);
        }
        self.atomico(|s| {
            let mut dir = s.nodo_vivo(dir0.num)?;
            let mut obj = s.nodo_vivo(obj0.num)?;
            if s.dir_buscar(&dir, nombre)?.is_some() {
                return Err(ErrorArchivos::YaExiste);
            }
            let ft = s.ft_de(obj.tipo().unwrap_or(TipoNodo::Archivo));
            s.dir_agregar(&mut dir, nombre, obj.num, ft)?;
            if obj.enlaces() == 0 {
                // Un huérfano conservado vuelve a tener nombre.
                s.huerfano_quitar(&mut obj)?;
                s.huerfanos.conservados.remove(&obj.num);
            }
            obj.poner_enlaces(obj.enlaces() + 1);
            let ahora = s.hora;
            obj.poner_cambio(ahora);
            s.marcar_modificado(&mut dir);
            s.escribir_inodo(&obj)?;
            s.escribir_inodo(&dir)?;
            Ok(())
        })
    }

    /// Un nodo que perdió su último nombre se conserva como huérfano.
    fn volver_huerfano(&mut self, ino: &mut Inodo) -> R<()> {
        self.huerfanos.conservados.insert(ino.num);
        self.huerfano_agregar(ino)
    }

    pub(crate) fn op_desenlazar(&mut self, directorio: u64, nombre: &[u8]) -> R<Desenlace> {
        let dir0 = self.directorio_valido(directorio)?;
        self.exigir_escritura()?;
        self.exigir_directorio(&dir0)?;
        self.comprobar_nombre_ext4(nombre)?;
        self.atomico(|s| {
            let mut dir = s.nodo_vivo(dir0.num)?;
            let (n, _) = match s.dir_buscar(&dir, nombre)? {
                Some(x) => x,
                None => return Err(ErrorArchivos::NoExiste),
            };
            if n == 0 || n > s.g.inodos {
                return Err(s.dano("entrada de directorio con un nodo fuera de rango", n as u64, s.g.inodos as u64, n as u64));
            }
            let mut obj = s.leer_inodo_crudo(n)?;
            if obj.es_directorio() {
                return Err(ErrorArchivos::EsDirectorio);
            }
            s.dir_quitar(&mut dir, nombre)?;
            let resto = obj.enlaces().saturating_sub(1);
            obj.poner_enlaces(resto);
            let ahora = s.hora;
            obj.poner_cambio(ahora);
            if resto == 0 {
                s.volver_huerfano(&mut obj)?;
            }
            s.marcar_modificado(&mut dir);
            s.escribir_inodo(&obj)?;
            s.escribir_inodo(&dir)?;
            Ok(Desenlace { nodo: n as u64, enlaces_restantes: resto })
        })
    }

    pub(crate) fn op_quitar_directorio(&mut self, directorio: u64, nombre: &[u8]) -> R<Desenlace> {
        let dir0 = self.directorio_valido(directorio)?;
        self.exigir_escritura()?;
        self.exigir_directorio(&dir0)?;
        self.comprobar_nombre_ext4(nombre)?;
        self.atomico(|s| {
            let mut dir = s.nodo_vivo(dir0.num)?;
            let (n, _) = match s.dir_buscar(&dir, nombre)? {
                Some(x) => x,
                None => return Err(ErrorArchivos::NoExiste),
            };
            if n == 0 || n > s.g.inodos {
                return Err(s.dano("entrada de directorio con un nodo fuera de rango", n as u64, s.g.inodos as u64, n as u64));
            }
            let mut obj = s.leer_inodo_crudo(n)?;
            if !obj.es_directorio() {
                return Err(ErrorArchivos::NoEsDirectorio);
            }
            if !s.dir_esta_vacio(&obj)? {
                return Err(ErrorArchivos::DirectorioNoVacio);
            }
            s.dir_quitar(&mut dir, nombre)?;
            obj.poner_enlaces(0);
            let ahora = s.hora;
            obj.poner_cambio(ahora);
            s.volver_huerfano(&mut obj)?;
            s.enlaces_dir_menos(&mut dir);
            s.marcar_modificado(&mut dir);
            s.escribir_inodo(&obj)?;
            s.escribir_inodo(&dir)?;
            Ok(Desenlace { nodo: n as u64, enlaces_restantes: 0 })
        })
    }

    pub(crate) fn op_renombrar(
        &mut self,
        dir_origen: u64,
        nombre_origen: &[u8],
        dir_destino: u64,
        nombre_destino: &[u8],
    ) -> R<Option<Desenlace>> {
        let o0 = self.directorio_valido(dir_origen)?;
        let d0 = self.directorio_valido(dir_destino)?;
        self.exigir_escritura()?;
        self.exigir_directorio(&o0)?;
        self.exigir_directorio(&d0)?;
        self.comprobar_nombre_ext4(nombre_origen)?;
        self.comprobar_nombre_ext4(nombre_destino)?;
        self.atomico(|s| {
            let mut dir_o = s.nodo_vivo(o0.num)?;
            let mut dir_d = if d0.num == o0.num { dir_o.clone() } else { s.nodo_vivo(d0.num)? };
            let mismo_dir = dir_o.num == dir_d.num;

            let (n_orig, _) = match s.dir_buscar(&dir_o, nombre_origen)? {
                Some(x) => x,
                None => return Err(ErrorArchivos::NoExiste),
            };
            if n_orig == 0 || n_orig > s.g.inodos {
                return Err(s.dano("entrada de directorio con un nodo fuera de rango", n_orig as u64, s.g.inodos as u64, n_orig as u64));
            }
            let mut orig = s.leer_inodo_crudo(n_orig)?;
            let destino = s.dir_buscar(&dir_d, nombre_destino)?;
            if let Some((n_dest, _)) = destino {
                if n_dest == n_orig {
                    return Ok(None);
                }
            }
            let es_dir = orig.es_directorio();
            // Un directorio no entra en sí mismo ni en sus descendientes.
            if es_dir && !mismo_dir {
                let mut actual = dir_d.num;
                let mut pasos = 0u32;
                loop {
                    if actual == orig.num {
                        return Err(ErrorArchivos::ArgumentoInvalido);
                    }
                    if actual == INODO_RAIZ {
                        break;
                    }
                    pasos += 1;
                    if pasos > s.g.inodos {
                        return Err(s.dano("ciclo en la cadena de padres", actual as u64, 0, pasos as u64));
                    }
                    let n = s.leer_inodo_crudo(actual)?;
                    actual = s.dir_padre(&n)?;
                }
            }
            let ft = s.ft_de(orig.tipo().unwrap_or(TipoNodo::Archivo));
            let mut reemplazado: Option<Desenlace> = None;
            let mut dest_era_dir = false;
            match destino {
                Some((n_dest, _)) => {
                    if n_dest == 0 || n_dest > s.g.inodos {
                        return Err(s.dano("entrada de directorio con un nodo fuera de rango", n_dest as u64, s.g.inodos as u64, n_dest as u64));
                    }
                    let mut dest = s.leer_inodo_crudo(n_dest)?;
                    if es_dir && !dest.es_directorio() {
                        return Err(ErrorArchivos::NoEsDirectorio);
                    }
                    if !es_dir && dest.es_directorio() {
                        return Err(ErrorArchivos::EsDirectorio);
                    }
                    if dest.es_directorio() {
                        if !s.dir_esta_vacio(&dest)? {
                            return Err(ErrorArchivos::DirectorioNoVacio);
                        }
                        dest_era_dir = true;
                        dest.poner_enlaces(0);
                    } else {
                        dest.poner_enlaces(dest.enlaces().saturating_sub(1));
                    }
                    let ahora = s.hora;
                    dest.poner_cambio(ahora);
                    let resto = dest.enlaces();
                    s.dir_reemplazar(&mut dir_d, nombre_destino, orig.num, ft)?;
                    if mismo_dir {
                        dir_o = dir_d.clone();
                    }
                    if resto == 0 {
                        s.volver_huerfano(&mut dest)?;
                    }
                    s.escribir_inodo(&dest)?;
                    reemplazado = Some(Desenlace { nodo: n_dest as u64, enlaces_restantes: resto });
                }
                None => {
                    if es_dir && !mismo_dir {
                        s.enlaces_dir_mas(&mut dir_d)?;
                    }
                    s.dir_agregar(&mut dir_d, nombre_destino, orig.num, ft)?;
                    if mismo_dir {
                        dir_o = dir_d.clone();
                    }
                }
            }
            // Quitar el nombre viejo (en el directorio de origen actualizado).
            s.dir_quitar(&mut dir_o, nombre_origen)?;
            if mismo_dir {
                dir_d = dir_o.clone();
            }
            if es_dir && !mismo_dir {
                s.dir_poner_padre(&mut orig, dir_d.num)?;
                // El directorio de destino queda igual: gana el subdirectorio que
                // llega (o ya lo sumó) y, si había uno reemplazado, pierde ese.
                s.enlaces_dir_menos(&mut dir_o);
            } else if es_dir && dest_era_dir {
                s.enlaces_dir_menos(&mut dir_d);
                if mismo_dir {
                    dir_o = dir_d.clone();
                }
            }
            let ahora = s.hora;
            orig.poner_cambio(ahora);
            s.marcar_modificado(&mut dir_o);
            if mismo_dir {
                dir_d = dir_o.clone();
            } else {
                s.marcar_modificado(&mut dir_d);
            }
            s.escribir_inodo(&orig)?;
            s.escribir_inodo(&dir_o)?;
            if !mismo_dir {
                s.escribir_inodo(&dir_d)?;
            }
            Ok(reemplazado)
        })
    }

    pub(crate) fn op_liberar(&mut self, nodo: u64) -> R<()> {
        let n = self.numero_de(nodo)?;
        if !self.huerfanos.conservados.contains(&n) {
            return Err(ErrorArchivos::NodoInvalido);
        }
        self.exigir_escritura()?;
        self.atomico(|s| {
            let mut ino = s.leer_inodo_crudo(n)?;
            if ino.enlaces() != 0 {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
            s.liberar_nodo_total(&mut ino)
        })
    }
}
