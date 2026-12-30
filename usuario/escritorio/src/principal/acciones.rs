//! Las acciones, los menús y la energía.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use dibujo::Rect;
use entorno::servidor::Servidor;
use entorno::sistema::energia;
use entorno::ventanas::{NOMBRE_APLICACIONES, NOMBRE_ARCHIVO};
use crate::atajos::Accion;
use crate::paneles::{Entrada, Menu};

use super::{SIN_APLICACIONES, Gesto, CualMenu, Escritorio, ahora};

impl Escritorio {
    pub(super) fn cerrar_menu(&mut self) {
        if self.menu.take().is_some() {
            // La sombra pasa del marco: es más simple repintar todo.
            self.danos.todo();
        }
    }

    /// La pantalla donde está el menú; sin él, donde se abriría: la del foco.
    pub(super) fn pantalla_del_menu(&self) -> Rect {
        let suya = self.menu.as_ref().and_then(|(_, m)| self.gestor.vista_en(m.rect.x + m.rect.ancho / 2, m.rect.y + m.rect.alto / 2));
        self.gestor.pantalla_de(suya.unwrap_or(self.gestor.vista_activa()))
    }

    pub(super) fn abrir_menu(&mut self, cual: CualMenu) {
        let entrada = |texto: &str, accion| Entrada { texto: String::from(texto), accion, distribucion: None };
        let (titulo, entradas, filtrable) = match cual {
            CualMenu::Lanzador => {
                let mut lista: Vec<Entrada> = [("Terminal", "terminal"), ("Archivos", "archivos"), ("Editor", "editor"), ("Monitor del sistema", "monitor"), ("Redes Wi-Fi", "wifi"), ("Datos móviles", "modem"), ("Cámara y TV", "camara"), ("Pantallas", "pantallas"), ("Impresoras y escáneres", "impresoras"), ("Bluetooth", "bluetooth"), ("Huellas", "huellas"), ("Discos en RAID", "raid")]
                    .iter()
                    .map(|(t, n)| entrada(t, Accion::Abrir(String::from(*n))))
                    .collect();
                match self.sesion.sistema.programas() {
                    Ok(programas) => {
                        for p in programas {
                            let nombre = p.strip_suffix(".elf").unwrap_or(&p);
                            if p != NOMBRE_ARCHIVO && p != NOMBRE_APLICACIONES && !lista.iter().any(|e| e.accion == Accion::Abrir(String::from(nombre))) {
                                lista.push(entrada(nombre, Accion::Abrir(String::from(nombre))));
                            }
                        }
                    }
                    Err(f) => self.aviso("No se pudo pedir la lista de programas", &f.to_string()),
                }
                let personalidad = self.sesion.configuracion.leer(entorno::linux::CLAVE_PERSONALIDAD);
                let con_linux = personalidad.map_or(true, |p| p == entorno::linux::PERSONALIDAD);
                if con_linux {
                    if let Err(f) = self.pedir_aplicaciones() {
                        self.aviso(SIN_APLICACIONES, &f.to_string());
                    }
                    lista.push(entrada("Distribuciones de Linux…", Accion::Abrir(String::from("distribuciones"))));
                }
                for (id, titulo) in self.gestor.minimizadas() {
                    lista.push(entrada(&format!("Restaurar: {}", titulo), Accion::Restaurar(id)));
                }
                lista.push(entrada("Salir, apagar, reiniciar…", Accion::Menu));
                ("Programas", lista, true)
            }
            CualMenu::Salida => {
                let lista = alloc::vec![
                    entrada("Salir del escritorio", Accion::SalirDelEscritorio),
                    entrada("Bloquear", Accion::Bloquear),
                    entrada("Suspender", Accion::Suspender),
                    entrada("Reiniciar", Accion::Reiniciar),
                    entrada("Apagar", Accion::Apagar),
                    entrada("Cancelar", Accion::Nada),
                ];
                ("Salir", lista, false)
            }
            CualMenu::Confirmar(otras) => {
                let cuantas = if otras == 1 { String::from("otra ventana") } else { format!("otras {} ventanas", otras) };
                let lista = alloc::vec![
                    entrada("Cancelar", Accion::Nada),
                    entrada(&format!("Salir y cerrar {}", cuantas), Accion::SalirDelEscritorio),
                ];
                ("¿Salir del escritorio?", lista, false)
            }
        };
        let menu = Menu::nuevo(&self.estilo, self.pantalla_del_menu(), titulo, entradas, filtrable);
        self.menu = Some((cual, menu));
        self.gesto = Gesto::Nada;
        self.danos.todo();
    }

    pub(super) fn alternar_menu(&mut self, cual: CualMenu) {
        let era = self.menu.as_ref().map(|m| m.0);
        self.cerrar_menu();
        if era != Some(cual) {
            self.abrir_menu(cual);
        }
    }

    pub(super) fn elegir(&mut self, s: &mut Servidor, i: usize) {
        let Some(accion) = self.menu.as_ref().and_then(|m| m.1.accion(i)) else { return };
        self.cerrar_menu();
        match accion {
            // Desde el lanzador, «Salir…» abre el otro menú.
            Accion::Menu => self.abrir_menu(CualMenu::Salida),
            otra => self.ejecutar(s, otra),
        }
    }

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
