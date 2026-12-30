//! Componer y mostrar, las pantallas y la integración.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use biblioteca as nv;
use dibujo::Rect;
use entorno::integracion::Mensaje;
use entorno::llamar::MAX_RESPUESTA;
use entorno::servidor::Servidor;
use nv::interfaz::senales;
use nv::Error;
use crate::compositor::Escena;
use crate::gestor::Contenido;

use super::{CLAVE_PANTALLAS, CLAVE_INTEGRACION, Escritorio, ahora};

impl Escritorio {
    pub(super) fn mirar_pantalla(&mut self) {
        let sucesos = self.pantalla.sucesos();
        if sucesos.recuperado {
            self.pantalla.recuperar();
            self.vestir_puntero();
            self.matizar();
            self.danos.todo();
        }
        if sucesos.conexion {
            self.volver_a_elegir_modo();
        }
        if sucesos.conexion || sucesos.otras {
            self.revisar_otras(true);
        }
    }

    pub(super) fn volver_a_elegir_modo(&mut self) {
        match self.pantalla.cambiar_modo(&self.estilo) {
            Ok(true) => self.reajustar(),
            Ok(false) => {
                self.pantalla.repintar();
                self.danos.todo();
            }
            // Sin ningún monitor se sigue como está hasta que haya otro.
            Err(e) => nv::eprintln!("escritorio: {}", e),
        }
    }

    /// Lo que llegó de la máquina anfitriona: su portapapeles, el tamaño de su
    /// ventana y lo que haya que contar.
    pub(super) fn mirar_integracion(&mut self, s: &mut Servidor) {
        let mut medida = None;
        loop {
            let Some(canal) = &self.integracion else { break };
            let m = match canal.leer() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => break,
                Err(_) => {
                    let _ = s.puerto.cancelar_espera(CLAVE_INTEGRACION);
                    self.integracion = None;
                    break;
                }
            };
            match Mensaje::leer(&m.datos) {
                Some(Mensaje::Texto(t)) if t.len() <= MAX_RESPUESTA - 64 => self.portapapeles = t,
                // Las demás pantallas quedan como están.
                Some(Mensaje::Medida { pantalla: 0, ancho, alto }) => medida = Some((ancho, alto)),
                Some(Mensaje::Aviso { titulo, texto }) => self.aviso(&titulo, &texto),
                _ => {}
            }
        }
        // Al arrastrar el borde de la ventana llegan muchas seguidas: vale la última.
        if let Some((ancho, alto)) = medida {
            self.pantalla.pedir_medida(ancho, alto);
            self.volver_a_elegir_modo();
            self.revisar_otras(true);
        }
    }

    /// Con otras pantallas, el puerto despierta cuando entra un cuadro.
    pub(super) fn oir_pantallas(&mut self, s: &mut Servidor) {
        let canal = self.pantalla.avisa_por().filter(|_| !self.pantalla.extras.is_empty());
        match canal {
            Some(c) if !self.oye_pantallas => {
                self.oye_pantallas = s.observar(c, CLAVE_PANTALLAS, senales::LEGIBLE | senales::PAR_CERRADO).is_ok();
            }
            None if self.oye_pantallas => {
                let _ = s.puerto.cancelar_espera(CLAVE_PANTALLAS);
                self.oye_pantallas = false;
            }
            _ => {}
        }
    }

    pub(super) fn cuadro(&mut self) {
        // Dormida, lo que cambie se junta hasta que despierte.
        if self.pantalla.apagada() {
            return;
        }
        // Con un cuadro por mostrarse no se compone otro: lo que cambie se
        // junta mientras tanto y el escritorio sigue atendiendo.
        let mostrando = self.pantalla.mostrando();
        if mostrando && (self.pantalla.ocupado() || self.pantalla.extras.is_empty()) {
            return;
        }
        let momento = ahora();
        let sigue = self.gestor.animar(momento);
        if sigue || self.animando {
            self.danos.todo();
        }
        self.animando = sigue;
        self.animar_efectos(momento);
        let falta = self.compositor.falta_rematar(&self.efectos.remate(0, momento));
        if !falta && self.danos.vacio() && !self.falta_en_otras(momento) {
            return;
        }
        // Antes que la principal: si esa espera el vsync, el servicio no las atendería.
        self.otros_cuadros(momento);
        if !mostrando && (falta || !self.danos.principal.vacio()) {
            self.cuadro_principal(momento);
            if self.por_revisar && self.pantalla.fijado() {
                self.revisar_otras(true);
            }
        }
        for a in core::mem::take(&mut self.pantalla.avisos) {
            self.aviso("Pantalla", &a);
        }
    }

    /// Si en alguna de las demás hay que rematar sin que nada compuesto cambie.
    fn falta_en_otras(&self, momento: u64) -> bool {
        self.pantalla.extras.iter().enumerate().any(|(i, e)| e.compositor.falta_rematar(&self.efectos.remate(i + 1, momento)))
    }

    /// Compone y muestra lo que cambió en las demás pantallas que ya pueden con otro
    /// cuadro: cada una lleva su ritmo.
    pub(super) fn otros_cuadros(&mut self, momento: u64) {
        if !self.pantalla.fijado() {
            return;
        }
        let mut se_fue = false;
        // Del último al primero: la que falla se quita de la lista.
        for i in (0..self.pantalla.extras.len().min(self.danos.otras.len())).rev() {
            let falta = self.pantalla.extras[i].compositor.falta_rematar(&self.efectos.remate(i + 1, momento));
            if (!falta && self.danos.otras[i].1.vacio()) || !self.pantalla.extras[i].libre() {
                continue;
            }
            let lugar = self.danos.otras[i].0;
            let aqui = |r: Rect| Rect::nuevo(r.x - lugar.x, r.y - lugar.y, r.ancho, r.alto);
            self.gestor.escena_de(i + 1, momento, &mut self.items);
            self.items.iter_mut().for_each(|x| (x.rect, x.recorte) = (aqui(x.rect), aqui(x.recorte)));
            let hijas: Vec<(Rect, &Contenido)> = self
                .hijas
                .iter()
                .filter_map(|h| self.rect_hija(h.id).filter(|r| !r.cruzar(&lugar).vacio()).map(|r| (aqui(r), &h.contenido)))
                .collect();
            let puntero = aqui(self.puntero_dibujado);
            let escena = Escena {
                estilo: &self.estilo,
                gestor: &self.gestor,
                items: &self.items,
                capas: Some(&self.capas),
                vista: i + 1,
                esquina: (lugar.x, lugar.y),
                hijas: &hijas,
                estados: Some(&self.efectos.estados),
                bloqueada: self.cerrojo.is_some(),
                puntero: (!self.puntero_dibujado.vacio()).then(|| (puntero.x, puntero.y, self.cursor.0.as_slice())),
                ms: momento / 1_000_000,
                toques: &self.efectos.toques_hoy,
            };
            let danos = &mut self.danos.otras[i].1;
            let compositor = &mut self.pantalla.extras[i].compositor;
            compositor.preparar(&escena, danos);
            compositor.pintar(&escena, danos);
            compositor.rematar(&self.efectos.remate(i + 1, momento), danos);
            let hecho = self.pantalla.presentar_en(i, danos);
            danos.limpiar();
            if let Err((causa, quitada)) = hecho {
                nv::eprintln!("escritorio: {}", causa);
                if quitada {
                    self.pantalla.avisos.push(format!("{}; se deja de usar", causa));
                    self.danos.otras.remove(i);
                    se_fue = true;
                } else {
                    danos.todo();
                }
            }
        }
        if se_fue {
            self.revisar_otras(false);
        }
    }

    pub(super) fn cuadro_principal(&mut self, momento: u64) {
        self.gestor.escena(momento, &mut self.items);
        let lugares: Vec<(Rect, usize)> =
            self.hijas.iter().enumerate().filter_map(|(i, h)| self.rect_hija(h.id).map(|r| (r, i))).collect();
        let hijas: Vec<(Rect, &Contenido)> = lugares.into_iter().map(|(r, i)| (r, &self.hijas[i].contenido)).collect();
        let escena = Escena {
            estilo: &self.estilo,
            gestor: &self.gestor,
            items: &self.items,
            capas: Some(&self.capas),
            vista: 0,
            esquina: (0, 0),
            hijas: &hijas,
            estados: Some(&self.efectos.estados),
            bloqueada: self.cerrojo.is_some(),
            puntero: (!self.puntero_dibujado.vacio())
                .then(|| (self.puntero_dibujado.x, self.puntero_dibujado.y, self.cursor.0.as_slice())),
            ms: momento / 1_000_000,
            toques: &self.efectos.toques_hoy,
        };
        let desde = nv::medir::ahora();
        self.compositor.preparar(&escena, &mut self.danos.principal);
        self.compositor.pintar(&escena, &self.danos.principal);
        self.compositor.rematar(&self.efectos.remate(0, momento), &mut self.danos.principal);
        let compuesto = nv::medir::desde(desde);
        let presentado = self.pantalla.presentar(self.compositor.pixeles(), &self.danos.principal);
        self.midiendo = compuesto.map(|c| (desde, c));
        self.danos.principal.limpiar();
        match presentado {
            Ok(a_la_vista) => {
                // El cursor y la gama se pueden poner desde que hay modo fijado.
                self.matizar();
                if a_la_vista {
                    self.a_la_vista(Ok(()));
                }
            }
            Err(e) => self.a_la_vista(Err(e)),
        }
    }

    /// El último cuadro quedó a la vista, o no se pudo.
    pub(super) fn a_la_vista(&mut self, hecho: Result<(), String>) {
        if let Some((desde, componer)) = self.midiendo.take()
            && let Some(total) = nv::medir::desde(desde)
        {
            let corto = |ns: u64| u32::try_from(ns).unwrap_or(u32::MAX).to_le_bytes();
            let partes = [corto(componer), corto(total.saturating_sub(componer))].concat();
            nv::medir::anotar(nv::medir::nota::CUADRO, total, &partes);
        }
        match hecho {
            Ok(()) => self.fallos_al_mostrar = 0,
            Err(e) => {
                self.fallos_al_mostrar += 1;
                nv::eprintln!("escritorio: {}", e);
                if self.fallos_al_mostrar >= 3 {
                    self.fin = Some(Some(e));
                } else {
                    // Si fue un modo que no entró, la pantalla volvió a otro.
                    let (ancho, alto) = self.pantalla.tamano();
                    if (ancho, alto) != (self.compositor.ancho, self.compositor.alto) {
                        self.reajustar();
                        self.revisar_otras(true);
                    }
                    self.pantalla.repintar();
                    self.danos.todo();
                    self.aviso("Pantalla", &e);
                }
            }
        }
    }
}
