//! Lo que rige en cada espacio y en cada ventana: las reglas, las opciones de los
//! acomodos y los huecos.

use alloc::rc::Rc;
use alloc::string::String;

use dibujo::Rect;

use super::*;
use crate::acomodos::{Efecto, Mesa, Opciones};
use crate::reglas::{Datos, DatosDeEspacio, etiquetar};

impl Gestor {
    /// Vuelve a ver qué reglas valen en cada espacio y le pone el acomodo que toca.
    pub(super) fn regir_espacios(&mut self) {
        for n in 0..self.espacios.len() {
            if self.espacios[n].nombre.is_empty() {
                continue;
            }
            let antes = self.espacios[n].rige.take();
            // Se guarda para que lo nuevo no pueda caer en su misma dirección.
            let op_antes = antes.as_ref().map(|r| r.op.clone());
            let suyas = || self.ventanas.iter().filter(|v| v.espacio == n && !v.minimizada && !v.escondida);
            let d = DatosDeEspacio {
                nombre: &self.espacios[n].nombre,
                pantalla: &self.vistas[self.vista_para(n)].nombre,
                ventanas: suyas().count(),
                en_mosaico: suyas().filter(|v| !v.flotante).count(),
                completa: suyas().any(|v| v.completa || v.maximizada),
            };
            let rige = self.reglas.regir(&d, antes);
            let clase = self.espacios[n].clase.or(rige.espacio.acomodo).unwrap_or(self.conducta.acomodo);
            let e = &mut self.espacios[n];
            if op_antes.is_none_or(|o| !Rc::ptr_eq(&o, &rige.op)) {
                e.version = e.version.wrapping_add(1);
            }
            e.rige = Some(rige);
            if clase != e.acomodo.clase {
                self.poner_clase(n, clase);
            }
        }
    }

    fn poner_clase(&mut self, n: usize, clase: Clase) {
        let antes = self.espacios[n].acomodo.clase;
        let mut acomodo = core::mem::take(&mut self.espacios[n].acomodo);
        self.con_mesa(n, |mesa| acomodo.cambiar_clase(clase, mesa));
        self.espacios[n].acomodo = acomodo;
        let flotan = clase == Clase::Flotante;
        if flotan != (antes == Clase::Flotante) {
            let ids: Vec<u32> = self
                .ventanas
                .iter()
                .filter(|v| v.espacio == n && !v.dialogo && !v.escondida && !v.minimizada && !v.fijada)
                .map(|v| v.id)
                .collect();
            for id in ids {
                self.poner_flotante(id, flotan);
            }
        }
    }

    /// Le pone un acomodo a un espacio, sobre lo que diga la configuración.
    pub fn usar_acomodo(&mut self, n: usize, clase: Option<Clase>, ahora: u64) {
        if let Some(e) = self.espacios.get_mut(n) {
            e.clase = clase;
            self.acomodar(ahora);
        }
    }

    pub fn acomodo_de(&self, n: usize) -> Clase {
        self.espacios.get(n).map_or(Clase::Mosaico, |e| e.acomodo.clase)
    }

    fn del_espacio(&self, n: usize) -> Option<&crate::reglas::DeEspacio> {
        Some(&self.espacios.get(n)?.rige.as_ref()?.espacio)
    }

    /// El lugar del mosaico: la pantalla sin las barras ni el margen.
    pub(super) fn area_de(&self, n: usize) -> Rect {
        let margen = self.del_espacio(n).and_then(|e| e.margen).unwrap_or(self.conducta.margen);
        con_lados(self.vistas[self.vista_para(n)].libre(), margen)
    }

    /// Lo que las barras dejan libre en la pantalla principal, con su margen.
    pub fn area_principal(&self) -> Rect {
        con_lados(self.vistas[0].libre(), self.conducta.margen)
    }

    /// El de las que flotan.
    pub(super) fn area_para_flotar(&self, n: usize) -> Rect {
        let margen = self.del_espacio(n).and_then(|e| e.margen_flotantes).unwrap_or(self.conducta.margen_flotantes);
        con_lados(self.vistas[self.vista_para(n)].libre(), margen)
    }

    /// Corre `f` con el lugar y las opciones con que se acomoda ese espacio.
    pub(super) fn con_mesa<T>(&self, n: usize, f: impl FnOnce(&Mesa<'_>) -> T) -> T {
        let s = self.del_espacio(n).and_then(|e| e.separacion).unwrap_or(self.conducta.separacion);
        let op = match self.espacios[n].rige.as_ref() {
            Some(r) => r.op.clone(),
            None => Rc::new(Opciones::fabrica()),
        };
        // Entre dos: la mitad de lo que piden los lados que se tocan.
        let separacion = ((s[1] + s[3]) / 2, (s[0] + s[2]) / 2);
        f(&Mesa { area: self.area_de(n), op: &op, separacion, puntero: self.puntero })
    }

    /// Mete una en el acomodo de un espacio, junto a `junto` o la que toque.
    pub(super) fn meter_en_acomodo(&mut self, id: u32, n: usize, junto: Option<u32>) {
        let mut acomodo = core::mem::take(&mut self.espacios[n].acomodo);
        let esta = |g: &Gestor, x: &u32| *x != id && g.ventana(*x).is_some_and(|v| v.espacio == n && !v.flotante);
        let marco = |g: &Gestor, j: Option<u32>| j.and_then(|j| g.ventana(j)).map_or(Rect::default(), |v| v.marco);
        self.con_mesa(n, |mesa| {
            let bajo = || {
                let (x, y) = self.puntero;
                self.ventanas.iter().find(|v| esta(self, &v.id) && acomodo.contiene(v.id) && v.marco.contiene(x, y)).map(|v| v.id)
            };
            let junto = junto
                .or_else(|| if mesa.op.partir_activa { None } else { bajo() })
                .or_else(|| self.espacios[n].historia.iter().rev().find(|x| esta(self, x)).copied());
            acomodo.insertar(id, junto, marco(self, junto), mesa);
        });
        self.espacios[n].acomodo = acomodo;
    }

    /// Un mensaje para el acomodo del espacio con el foco.
    pub fn mensaje(&mut self, id: Option<u32>, palabras: &[&str], ahora: u64) -> Result<(), String> {
        let id = id.or(self.foco());
        let n = id.and_then(|i| self.ventana(i)).map_or(self.actual, |v| v.espacio);
        match palabras {
            ["usar", "configurado"] => {
                self.usar_acomodo(n, None, ahora);
                return Ok(());
            }
            ["usar", c] => {
                let clase = Clase::de(c).ok_or_else(|| alloc::format!("«{}» no es un acomodo", c))?;
                self.usar_acomodo(n, Some(clase), ahora);
                return Ok(());
            }
            ["ciclo", resto @ ..] => {
                let todas: Result<Vec<Clase>, String> = if resto.is_empty() {
                    Ok(Clase::todas().filter_map(Clase::de).collect())
                } else {
                    resto.iter().map(|c| Clase::de(c).ok_or_else(|| alloc::format!("«{}» no es un acomodo", c))).collect()
                };
                let todas = todas?;
                let i = todas.iter().position(|c| *c == self.acomodo_de(n)).map_or(0, |i| (i + 1) % todas.len());
                self.usar_acomodo(n, Some(todas[i]), ahora);
                return Ok(());
            }
            _ => {}
        }
        let mut acomodo = core::mem::take(&mut self.espacios[n].acomodo);
        let r = self.con_mesa(n, |mesa| acomodo.mensaje(id, palabras, mesa));
        self.espacios[n].acomodo = acomodo;
        if let Efecto::Enfocar(otra) = r? {
            self.enfocar(otra, ahora);
        }
        self.acomodar(ahora);
        Ok(())
    }

    /// Los dedos corren la cinta de columnas; `true` si la hay.
    pub fn correr_cinta(&mut self, puntos: i32, ahora: u64) -> bool {
        let n = self.actual;
        let mut acomodo = core::mem::take(&mut self.espacios[n].acomodo);
        let corre = self.con_mesa(n, |mesa| acomodo.correr(puntos, mesa));
        self.espacios[n].acomodo = acomodo;
        if corre {
            self.acomodar(ahora);
            self.ventanas.iter_mut().filter(|v| v.espacio == n).for_each(Ventana::asentar);
        }
        corre
    }

    /// Al levantar los dedos, el foco pasa a la columna que quedó en medio.
    pub fn soltar_cinta(&mut self, encajar: bool, ahora: u64) {
        let Some(id) = self.espacios[self.actual].acomodo.en_medio() else { return };
        self.enfocar(id, ahora);
        if encajar {
            let _ = self.mensaje(Some(id), &["a_la_vista"], ahora);
        }
    }

    /// Lo que dice qué hacer al entrar a un espacio vacío, si está vacío.
    pub fn si_vacio(&self, n: usize) -> Option<&str> {
        self.del_espacio(n)?.si_vacio.as_deref().filter(|_| !self.ocupado(n))
    }

    // --- Las reglas de ventana -----------------------------------------------------------------------

    /// Lo que las reglas miran de una.
    pub(super) fn datos_de<'a>(&'a self, v: &'a Ventana, foco: Option<u32>) -> Datos<'a> {
        Datos {
            titulo: &v.titulo,
            titulo_inicial: &v.titulo_inicial,
            programa: &v.programa,
            distribucion: &v.distribucion,
            etiquetas: &v.etiquetas,
            contenido: v.contiene,
            espacio: self.nombre_de_espacio(v.espacio),
            pantalla: &self.vistas[self.vista_para(v.espacio)].nombre,
            flotante: v.flotante,
            completa: v.completa,
            maximizada: v.maximizada,
            fijada: v.fijada,
            en_grupo: v.grupo.is_some(),
            foco: foco == Some(v.id),
            dialogo: v.dialogo,
            sin_marco: v.sin_marco,
            urgente: v.urgente,
        }
    }

    /// Vuelve a aplicar las reglas a las ventanas que cambiaron de estado. `true` si
    /// algo se ve distinto. Sin cambios no reserva nada.
    pub fn revisar_reglas(&mut self, ahora: u64) -> bool {
        let foco = self.foco();
        let mut cambio = false;
        let mut cuales = core::mem::take(&mut self.cuales);
        for i in 0..self.ventanas.len() {
            let v = &self.ventanas[i];
            let bloqueado = v.grupo.is_some_and(|g| self.grupos_bloqueados || self.grupo(g).is_some_and(|g| g.bloqueado));
            let bits = [v.flotante, v.completa, v.maximizada, v.fijada, v.grupo.is_some(), foco == Some(v.id), v.urgente, bloqueado];
            let bits = bits.iter().fold(0u64, |b, x| b << 1 | u64::from(*x));
            let del_espacio = self.espacios[v.espacio].version;
            let firma = (bits | (v.espacio as u64) << 8 | (self.vista_para(v.espacio) as u64) << 40, v.version, self.version_reglas ^ del_espacio << 16);
            if v.firma == firma {
                continue;
            }
            // Los bits del grupo y su candado cambian los colores del borde.
            const DEL_GRUPO: u64 = 0b1001;
            let igual_base = (v.firma.1, v.firma.2) == (firma.1, firma.2) && (v.firma.0 ^ firma.0) & !(0xff & !DEL_GRUPO) == 0;
            self.reglas.cuales(&self.datos_de(v, foco), &mut cuales);
            if igual_base && cuales == v.reglas {
                self.ventanas[i].firma = firma;
                continue;
            }
            let mut base = self.del_espacio(v.espacio).map(|e| e.ventanas.clone()).unwrap_or_default();
            self.bordes.poner(&mut base, v.grupo.is_some(), bloqueado);
            let antes = core::mem::take(&mut self.ventanas[i].reglas);
            let v = &self.ventanas[i];
            let mut aspecto = self.reglas.aspecto(&self.datos_de(v, foco), &base, &mut cuales);
            aspecto.sumar(&v.propias);
            let nuevas: Vec<String> = self.reglas.etiquetas_de(&cuales, &antes).map(String::from).collect();
            let v = &mut self.ventanas[i];
            v.aspecto = aspecto;
            v.reglas.clone_from(&cuales);
            v.firma = firma;
            for e in nuevas {
                if etiquetar(&mut v.etiquetas, &e) {
                    // Las que miran etiquetas se ven en la vuelta que sigue.
                    v.tocar();
                }
            }
            cambio = true;
        }
        self.cuales = cuales;
        if cambio {
            self.acomodar(ahora);
        }
        cambio
    }

    pub fn poner_titulo(&mut self, id: u32, titulo: String) {
        if let Some(v) = self.ventana_mut(id) {
            v.titulo = titulo;
            v.tocar();
        }
    }

    pub fn etiquetar(&mut self, id: u32, cambio: &str) {
        if let Some(v) = self.ventana_mut(id)
            && etiquetar(&mut v.etiquetas, cambio)
        {
            v.tocar();
        }
    }

    pub fn sin_etiquetas(&mut self, id: u32) {
        if let Some(v) = self.ventana_mut(id) {
            v.etiquetas.clear();
            v.tocar();
        }
    }

    /// Le pone algo a una ventana por encima de las reglas; `nada` lo quita.
    pub fn propiedad(&mut self, id: u32, clave: &str, valor: &str, recursos: &mut aspecto::Recursos) -> Result<(), String> {
        let Some(v) = self.ventana_mut(id) else { return Err(String::from("esa ventana no está")) };
        if !v.propias.poner(clave, valor, recursos)? {
            return Err(alloc::format!("«{}» no es algo que se le pueda poner a una ventana", clave));
        }
        v.tocar();
        Ok(())
    }

    /// El programa de una de Linux, que se sabe después de crearla. Si todavía no
    /// muestra nada, las reglas de al abrir se aplican como si fuera nueva.
    pub fn identificar(&mut self, id: u32, programa: &str, distribucion: &str, ahora: u64) {
        let foco = self.foco();
        let Some(v) = self.ventana_mut(id) else { return };
        if v.programa == programa && v.distribucion == distribucion {
            return;
        }
        (v.programa, v.distribucion) = (String::from(programa), String::from(distribucion));
        v.tocar();
        let estrena = v.contenido.pixeles.is_empty();
        if estrena && let Some(v) = self.ventana(id) {
            let e = self.reglas.estreno(&self.datos_de(v, foco));
            self.estrenar(id, &e, ahora);
        }
    }
}
