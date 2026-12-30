//! Las acciones y la energía.

use alloc::format;
use alloc::string::ToString;
use entorno::servidor::Servidor;
use entorno::sistema::energia;
use crate::atajos::Accion;

use super::{CualMenu, Escritorio, ahora};

impl Escritorio {
    pub(super) fn ejecutar(&mut self, s: &mut Servidor, accion: Accion) {
        let momento = ahora();
        let foco = self.gestor.foco();
        match accion {
            Accion::Abrir(nombre) => {
                self.cerrar_menu();
                self.abrir(s, &nombre);
            }
            Accion::Linux { nombre, distribucion, argumentos, en_terminal } => {
                self.cerrar_menu();
                self.abrir_de_linux(s, &nombre, &distribucion, &argumentos, en_terminal);
            }
            Accion::Lanzador => return self.alternar_menu(CualMenu::Lanzador),
            Accion::Menu => return self.alternar_menu(CualMenu::Salida),
            Accion::Cerrar => {
                if let Some(f) = foco {
                    self.pedir_cerrar(f);
                }
            }
            Accion::PantallaCompleta => {
                if let Some(f) = foco {
                    self.gestor.alternar_completa(f, momento);
                }
            }
            Accion::Flotante => {
                if let Some(f) = foco {
                    self.gestor.alternar_flotante(f, momento);
                }
            }
            Accion::Minimizar => {
                if let Some(f) = foco {
                    self.gestor.minimizar(f, momento);
                }
            }
            Accion::Restaurar(id) => self.gestor.restaurar(id, momento),
            Accion::Foco(d) => self.gestor.foco_hacia(d, momento),
            Accion::Mover(d) => self.gestor.mover_hacia(d, momento),
            Accion::Espacio(n) => self.gestor.ir_a(n, momento),
            Accion::Llevar(n) => {
                if let Some(f) = foco {
                    self.gestor.llevar(f, n, momento);
                }
            }
            Accion::Siguiente => self.gestor.siguiente(momento),
            Accion::OtraPantalla => self.gestor.otra_pantalla(false, momento),
            Accion::LlevarAOtraPantalla => self.gestor.otra_pantalla(true, momento),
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
        self.danos.todo();
    }

    pub(super) fn energia(&mut self, que: u32) {
        if let Err(f) = self.sesion.sistema.energia(que) {
            self.aviso("No se pudo", &f.to_string());
        }
    }
}
