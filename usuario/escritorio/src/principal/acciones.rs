//! Las acciones: de los atajos, los clics, los gestos, los paneles, la barra y la orden
//! `escritorio`.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use entorno::servidor::Servidor;
use entorno::sistema::energia;
use crate::atajos::{Accion, DeGrupo, Parte};
use crate::reglas::{AspectoDeVentana, Estreno};

use super::mando::PorEstrenar;
use super::{CualMenu, Escritorio, ahora};

/// Lo que ni un atajo marcado para la pantalla bloqueada puede hacer: quitar el
/// bloqueo, o mandarle algo a una ventana.
fn prohibida_con_bloqueo(a: &Accion) -> bool {
    matches!(
        a,
        Accion::SalirDelEscritorio
            | Accion::Menu
            | Accion::Lanzador
            | Accion::PasarTecla
            | Accion::EnviarAtajo(_)
            | Accion::EnviarTecla(..)
            | Accion::ElegirYMatar
            | Accion::SoltarCaptura
            | Accion::Arrastrar
            | Accion::Estirar { .. }
    )
}

impl Escritorio {
    pub(super) fn ejecutar(&mut self, s: &mut Servidor, accion: Accion) {
        self.ejecutar_si(s, accion);
    }

    /// `false` si no había con qué hacerla.
    pub(super) fn ejecutar_si(&mut self, s: &mut Servidor, accion: Accion) -> bool {
        let antes = (self.gestor.actual, self.gestor.vista_activa(), self.gestor.foco());
        let pudo = self.cumplir(s, accion, None);
        // Con el ratón, el puntero ya está donde la persona lo puso.
        if self.botones == 0 && self.mando.de_raton.is_none() {
            self.puntero_tras_el_foco(s, antes);
        }
        self.danos.todo();
        pudo
    }

    /// `sobre`: la ventana de que se habla, si no es la del foco.
    fn cumplir(&mut self, s: &mut Servidor, accion: Accion, sobre: Option<u32>) -> bool {
        if self.cerrojo.is_some() && prohibida_con_bloqueo(&accion) {
            return false;
        }
        let momento = ahora();
        let foco = sobre.or_else(|| self.gestor.foco());
        // Las que son de una ventana no hacen nada sin ella.
        macro_rules! con {
            (|$f:ident| $e:expr) => {
                match foco {
                    Some($f) => {
                        $e;
                    }
                    None => return false,
                }
            };
        }
        let g = &mut self.gestor;
        match accion {
            Accion::Abrir(nombre) => {
                self.cerrar_menu();
                self.abrir(s, &nombre);
            }
            Accion::Linux { nombre, distribucion, argumentos, en_terminal } => {
                self.cerrar_menu();
                self.abrir_de_linux(s, &nombre, &distribucion, &argumentos, en_terminal);
            }
            Accion::Ejecutar { orden, reglas } => return self.correr_orden(s, &orden, &reglas),
            Accion::Lista(todas) => {
                let mut pudo = false;
                for a in todas {
                    pudo |= self.cumplir(s, a, sobre);
                }
                return pudo;
            }
            Accion::Sobre(cual, a) => match g.seleccionar(&cual) {
                Some(id) => return self.cumplir(s, *a, Some(id)),
                None => return false,
            },
            Accion::De(Parte::Barra, p) => self.accion_de_barra(s, &p),
            Accion::De(Parte::Paneles, p) => self.accion_de_paneles(s, &p),
            Accion::De(Parte::Efectos, p) => self.accion_de_efectos(s, &p),
            Accion::Lanzador => self.alternar_menu(CualMenu::Lanzador),
            Accion::Menu => self.alternar_menu(CualMenu::Salida),

            Accion::Cerrar => con!(|f| self.pedir_cerrar(f)),
            Accion::Matar => con!(|f| self.matar(f)),
            Accion::ElegirYMatar => self.elegir_y_matar(),
            Accion::PantallaCompleta => con!(|f| g.alternar_completa(f, momento)),
            Accion::PonerCompleta(c) => con!(|f| g.poner_completa(f, c, momento)),
            Accion::Maximizar(c) => con!(|f| g.maximizar(f, c, momento)),
            Accion::Cubrir { cubre, dicho } => con!(|f| g.cubrir_y_decir(f, cubre, dicho, momento)),
            Accion::Flotante => con!(|f| g.alternar_flotante(f, momento)),
            Accion::PonerFlotante(c) => con!(|f| g.cambiar_flotante(f, c, momento)),
            Accion::Fijar(c) => con!(|f| g.fijar(f, c, momento)),
            Accion::Seudo(c) => con!(|f| g.seudo(f, c, momento)),
            Accion::Centrar => con!(|f| g.centrar(f, momento)),
            Accion::Minimizar => con!(|f| g.minimizar(f, momento)),
            Accion::Restaurar(id) => {
                if let Some(id) = id.or_else(|| g.minimizadas().first().map(|v| v.id)) {
                    g.restaurar(id, momento);
                }
            }
            Accion::Adelante => con!(|f| g.poner_al_frente(f, true)),
            Accion::Atras => con!(|f| g.poner_al_frente(f, false)),
            Accion::MoverA(x, y) => con!(|f| g.mover_a(f, x, y, momento)),
            Accion::MoverPor(dx, dy) => con!(|f| g.mover_por(f, dx, dy, momento)),
            Accion::Medir(x, y) => con!(|f| g.medir_ventana(f, x, y, momento)),
            Accion::Crecer(dx, dy) => con!(|f| g.crecer(f, dx, dy, momento)),
            Accion::Arrastrar => return self.arrastrar_con_atajo(None, sobre),
            Accion::Estirar { proporcion } => return self.arrastrar_con_atajo(Some(proporcion), sobre),
            Accion::Etiquetar(e) => con!(|f| g.etiquetar(f, &e)),
            Accion::SinEtiquetas => con!(|f| g.sin_etiquetas(f)),
            Accion::Propiedad(clave, valor) => {
                let Some(f) = foco else { return false };
                if let Err(e) = g.propiedad(f, &clave, &valor, &mut self.recursos) {
                    self.aviso("Acción", &e);
                    return false;
                }
            }
            Accion::Tragada => con!(|f| g.alternar_tragada(f, momento)),

            Accion::Foco(d) => {
                let antes = (g.foco(), g.actual);
                g.foco_hacia(d, momento);
                return antes != (g.foco(), g.actual);
            }
            Accion::Mover(d) => con!(|f| g.mover_ventana(f, d, momento)),
            Accion::MoverConGrupo(d) => con!(|f| g.mover_con_grupo(f, d, momento)),
            Accion::Intercambiar(otra) => con!(|f| g.intercambiar(f, &otra, momento)),
            Accion::Siguiente => g.siguiente(momento),
            Accion::Recorrer { atras, flotan } => g.recorrer(atras, flotan, momento),
            Accion::Enfocar(cual) => match g.seleccionar(&cual) {
                Some(id) => g.enfocar(id, momento),
                None => return false,
            },
            Accion::EnfocarUltima => g.enfocar_ultima(momento),
            Accion::EnfocarUrgente => g.enfocar_urgente(momento),
            Accion::Acomodo(palabras) => {
                let palabras: Vec<&str> = palabras.iter().map(String::as_str).collect();
                if let Err(e) = g.mensaje(sobre, &palabras, momento) {
                    self.aviso("Acomodo", &e);
                    return false;
                }
            }
            // Estas dos son de todos los grupos, haya ventana o no.
            Accion::Grupo(DeGrupo::BloquearTodos(c)) => g.grupos_bloqueados = c.a(g.grupos_bloqueados),
            Accion::Grupo(DeGrupo::IgnorarBloqueo(c)) => g.conducta.grupo_ignorar_bloqueo = c.a(g.conducta.grupo_ignorar_bloqueo),
            Accion::Grupo(que) => con!(|f| g.agrupar(f, que, momento)),

            Accion::Espacio(n) | Accion::Llevar(n) if n >= g.numerados() => return false,
            Accion::Espacio(n) => g.ir_a_uno(n, momento),
            Accion::Llevar(n) => con!(|f| g.llevar(f, n, momento)),
            Accion::IrA(d) => g.ir_a_destino(&d, momento),
            Accion::TraerAqui(d) => {
                let Some(n) = g.resolver(&d) else { return false };
                let aqui = g.vista_activa();
                g.mostrar(n, Some(aqui), momento);
                g.ir_a(n, momento);
            }
            Accion::LlevarA { a, seguir } => con!(|f| g.llevar_a_destino(f, &a, seguir, momento)),
            Accion::Mostrar(d) => {
                let Some(n) = g.resolver(&d) else { return false };
                g.mostrar(n, None, momento);
            }
            Accion::Especial(nombre) => return g.alternar_especial(&nombre, momento),
            Accion::EspacioAPantalla(d, p) => {
                let n = match d {
                    Some(d) => g.resolver(&d),
                    None => Some(g.actual),
                };
                let (Some(n), Some(i)) = (n, g.resolver_pantalla(&p)) else { return false };
                g.espacio_a_vista(n, i, momento);
            }
            Accion::NombrarEspacio(nombre) => g.nombrar_espacio(g.actual, &nombre),
            Accion::NumerarEspacio(a) => return g.numerar_espacio(g.actual, a, momento),
            Accion::IntercambiarPantallas(a, b) => {
                let (Some(a), Some(b)) = (g.resolver_pantalla(&a), g.resolver_pantalla(&b)) else { return false };
                g.intercambiar_pantallas(a, b, momento);
            }

            Accion::OtraPantalla => g.otra_pantalla(false, momento),
            Accion::LlevarAOtraPantalla => g.otra_pantalla(true, momento),
            Accion::FocoAPantalla(p) => {
                let Some(i) = g.resolver_pantalla(&p) else { return false };
                g.ir_a_vista(i, momento);
            }
            Accion::LlevarAPantalla { a, seguir } => {
                let (Some(f), Some(i)) = (foco, g.resolver_pantalla(&a)) else { return false };
                g.llevar_a_pantalla(f, i, seguir, momento);
            }
            Accion::Pantallas(c) => {
                let encendidas = c.a(!self.pantalla.apagada());
                self.apagar_pantallas(!encendidas);
            }

            Accion::PunteroA(x, y) => self.poner_puntero_en(s, (x, y)),
            Accion::PunteroAEsquina(cual) => {
                let Some(m) = foco.and_then(|f| g.ventana(f)).map(|v| v.marco) else { return false };
                let x = if matches!(cual, 1 | 2) { m.derecha() - 1 } else { m.x };
                let y = if cual < 2 { m.abajo() - 1 } else { m.y };
                self.poner_puntero_en(s, (x, y));
            }
            Accion::Modo(nombre) => {
                if !nombre.is_empty() && !self.atajos.0.iter().any(|a| a.modo == nombre) {
                    self.aviso("Atajos", &format!("el modo «{}» no tiene atajos", nombre));
                    return false;
                }
                self.mando.mano.poner_modo(&nombre);
            }
            Accion::PasarTecla => (self.mando.tecla, self.mando.de_raton) = (None, None),
            Accion::EnviarAtajo(c) => {
                let Some(f) = foco else { return false };
                return self.mandar_tecla(f, &c, true) && self.mandar_tecla(f, &c, false);
            }
            Accion::EnviarTecla(c, presionada) => {
                let Some(f) = foco else { return false };
                return self.mandar_tecla(f, &c, presionada);
            }
            Accion::SoltarCaptura => {
                let Some(v) = self.captada else { return false };
                self.capturas.retain(|c| c.0 != v);
                self.contar_captura();
            }
            Accion::Suceso(texto) => self.mando.sueltos.push(crate::control::suceso("propio", &[("texto", &texto)])),
            Accion::Recargar => {
                self.mando.al_vuelo.clear();
                self.rehacer(s);
            }
            // `ejecutar_si` ya lo ensucia todo.
            Accion::Repintar => self.repintar_consolas(),

            Accion::SalirDelEscritorio => self.fin = Some(None),
            Accion::Apagar => self.energia(energia::APAGAR),
            Accion::Reiniciar => self.energia(energia::REINICIAR),
            Accion::Bloquear => {
                if let Err(f) = self.sesion.sistema.bloquear() {
                    self.aviso("Bloquear", &format!("{}", f));
                }
            }
            Accion::Suspender => self.energia(energia::SUSPENDER),
            Accion::Nada => {}
        }
        true
    }

    /// Mueve (`None`) o estira la ventana bajo el puntero mientras siga apretado lo que
    /// disparó el atajo.
    fn arrastrar_con_atajo(&mut self, proporcion: Option<bool>, sobre: Option<u32>) -> bool {
        let codigo = self.mando.de_raton.or_else(|| self.mando.tecla.map(|t| t.codigo));
        let (x, y) = self.puntero;
        let id = sobre.or_else(|| self.gestor.golpe(x, y).map(|g| g.0));
        // Sin nada apretado no habría cómo soltarla.
        let (Some(codigo), Some(id)) = (codigo, id) else { return false };
        self.mando.con_proporcion = proporcion == Some(true);
        self.agarrar(id, proporcion.map(|_| 0));
        let agarrada = matches!(self.gesto, super::Gesto::Mover { .. } | super::Gesto::Estirar { .. });
        self.mando.arrastre_de_tecla = agarrada.then_some(codigo);
        agarrada
    }

    /// Una orden del intérprete o de Linux, sin ventana suya; `reglas` son para la
    /// primera ventana que abra.
    fn correr_orden(&mut self, s: &mut Servidor, orden: &str, reglas: &[(String, String)]) -> bool {
        let (mut estreno, mut propias) = (Estreno::default(), AspectoDeVentana::default());
        for (clave, valor) in reglas {
            let puesta = match estreno.poner(clave, valor) {
                Ok(false) => propias.poner(clave, valor, &mut self.recursos),
                otra => otra,
            };
            match puesta {
                Ok(true) => {}
                Ok(false) => self.aviso("Acción", &format!("«{}» no es una regla de ventana", clave)),
                Err(e) => self.aviso("Acción", &format!("{}: {}", clave, e)),
            }
        }
        let programa = self.siguiente_programa;
        if let Err(f) = self.lanzar_programa(s, orden, "interprete.elf", &["-c", orden], true) {
            self.aviso(&format!("No se pudo correr «{}»", orden), &f.to_string());
            return false;
        }
        if !reglas.is_empty() {
            self.mando.por_estrenar.push(PorEstrenar { programa, estreno, propias, vence: ahora() + 60_000_000_000 });
        }
        true
    }

    pub(super) fn energia(&mut self, que: u32) {
        if let Err(f) = self.sesion.sistema.energia(que) {
            self.aviso("No se pudo", &f.to_string());
        }
    }
}
