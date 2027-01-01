//! Manijas con dueño y un tipo envoltorio por cada tipo de objeto del núcleo.
//!
//! `Manija` es dueña de una manija del núcleo: al soltarla la cierra. Cada tipo
//! de objeto (`Proceso`, `Hilo`, `Canal`…) envuelve una `Manija`, se comporta
//! como ella (`Deref`) y agrega los métodos de sus llamadas. Los métodos que
//! reciben otros objetos toman referencias (`&Hilo`, `&Memoria`…), así que
//! nunca se pasa por error una manija de otro tipo.
//!
//! Los valores numéricos de propiedades de objeto (`ObjetoLeerPropiedad` y
//! `ObjetoEscribirPropiedad`) viajan siempre como 8 bytes en el orden de la
//! máquina.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::mem;
use core::ops::Deref;
use core::slice;

use comun::llamadas::{
    self as interfaz, ArgumentosProceso, Cache, ClasePlanificacion, ConfigContadores, InfoAparato,
    InfoBarRedimensionable, InfoFuncionesVirtuales, InfoRanura, InfoEnergia, InfoGrupo, InfoHilo, InfoManija, InfoPantalla, InfoProceso, InfoRegion, Instante,
    MedicionesCpu, MedicionesSistema, ModoInterrupcion, PruebaDepurador, OperacionMemoria, OperacionPaginador,
    PlataformaInterrupcion, PoliticaFrecuencia, RegistrosDepuracion, RegistrosGenerales,
    SalidaInvitado, TipoObjeto, TipoRecurso, derechos, propiedad, GuidEfi, InfoVariablesEfi, ContadoresErrores, EstadoAer,
    EventoSeguridad, InfoPilaSombra, InfoRespaldo, InfoSeguridad, PedidoRespaldo, PoliticaRespaldo, ResultadoRespaldo,
};

use crate::llamada::{self, Bruta, Error};

/// Convierte el número de tipo que viaja en los mensajes en un `TipoObjeto`.
pub const fn tipo_desde_u32(valor: u32) -> Option<TipoObjeto> {
    Some(match valor {
        1 => TipoObjeto::Proceso,
        2 => TipoObjeto::Hilo,
        3 => TipoObjeto::Espacio,
        4 => TipoObjeto::Memoria,
        5 => TipoObjeto::Canal,
        6 => TipoObjeto::Puerto,
        7 => TipoObjeto::Evento,
        8 => TipoObjeto::ParEventos,
        9 => TipoObjeto::Temporizador,
        10 => TipoObjeto::Interrupcion,
        11 => TipoObjeto::Aparato,
        12 => TipoObjeto::DominioDma,
        13 => TipoObjeto::Fijacion,
        14 => TipoObjeto::Grupo,
        15 => TipoObjeto::Paginador,
        16 => TipoObjeto::Recurso,
        17 => TipoObjeto::Excepcion,
        18 => TipoObjeto::Suspension,
        19 => TipoObjeto::MaquinaVirtual,
        20 => TipoObjeto::ProcesadorVirtual,
        21 => TipoObjeto::Contadores,
        23 => TipoObjeto::TransporteDepuracion,
        24 => TipoObjeto::Respaldo,
        25 => TipoObjeto::AparatoAcpi,
        _ => return None,
    })
}

/// Manija de un objeto del núcleo con dueño: al soltarla se cierra.
#[derive(Debug)]
pub struct Manija {
    bruta: Bruta,
}

/// Envuelve una manija recién recibida del núcleo.
fn envolver(bruta: Bruta) -> Manija {
    Manija { bruta }
}

impl Manija {
    /// Toma la propiedad de una manija en bruto.
    ///
    /// # Seguridad
    /// `bruta` debe ser una manija abierta de este proceso que nadie más vaya
    /// a cerrar: al soltar la `Manija` se cierra.
    pub unsafe fn desde_bruto(bruta: Bruta) -> Manija {
        Manija { bruta }
    }

    /// El valor en bruto, para pasarlo al núcleo. La manija sigue siendo del dueño.
    pub const fn en_bruto(&self) -> Bruta {
        self.bruta
    }

    /// Entrega la manija en bruto sin cerrarla: quien la recibe es su dueño.
    pub fn soltar_sin_cerrar(self) -> Bruta {
        let bruta = self.bruta;
        mem::forget(self);
        bruta
    }

    /// Nueva manija al mismo objeto con los derechos pedidos (`derechos::MISMOS` = los mismos).
    pub fn duplicar(&self, derechos: u32) -> Result<Manija, Error> {
        Ok(envolver(llamada::manija_duplicar(self.bruta, derechos)?))
    }

    /// Nueva manija al mismo objeto con los mismos derechos.
    pub fn duplicar_igual(&self) -> Result<Manija, Error> {
        self.duplicar(derechos::MISMOS)
    }

    /// Cambia esta manija por otra al mismo objeto con los derechos pedidos. Si
    /// falla, la manija queda como estaba.
    pub fn reemplazar(&mut self, derechos: u32) -> Result<(), Error> {
        self.bruta = llamada::manija_reemplazar(self.bruta, derechos)?;
        Ok(())
    }

    /// Tipo, derechos e identificadores del objeto.
    pub fn info(&self) -> Result<InfoManija, Error> {
        llamada::manija_info(self.bruta)
    }

    /// Tipo del objeto.
    pub fn tipo(&self) -> Result<TipoObjeto, Error> {
        Ok(self.info()?.tipo)
    }

    /// Espera a que alguna de las señales esté activa y devuelve las observadas.
    /// El plazo es un instante monotónico absoluto (`PLAZO_INFINITO` = nunca vence).
    pub fn esperar(&self, senales: u32, plazo: Instante) -> Result<u32, Error> {
        llamada::objeto_esperar(self.bruta, senales, plazo)
    }

    /// Espera con un plazo relativo.
    pub fn esperar_durante(
        &self,
        senales: u32,
        duracion: crate::tiempo::Duracion,
    ) -> Result<u32, Error> {
        self.esperar(senales, crate::tiempo::plazo_en(duracion))
    }

    /// Cambia señales de usuario del objeto.
    pub fn senalar(&self, limpiar: u32, poner: u32) -> Result<(), Error> {
        llamada::objeto_senalar(self.bruta, limpiar, poner)
    }

    /// Cambia señales de usuario del otro extremo de un par.
    pub fn senalar_par(&self, limpiar: u32, poner: u32) -> Result<(), Error> {
        llamada::objeto_senalar_par(self.bruta, limpiar, poner)
    }

    /// Espera asíncrona: al cumplirse se encola un `Paquete` en el puerto.
    pub fn esperar_asincrono(
        &self,
        puerto: &Puerto,
        clave: u64,
        senales: u32,
        modo: u32,
    ) -> Result<(), Error> {
        llamada::objeto_esperar_asincrono(self.bruta, puerto.en_bruto(), clave, senales, modo)
    }

    /// Lee una propiedad (ver `interfaz::propiedad`); devuelve los bytes escritos.
    pub fn leer_propiedad(&self, propiedad: u32, destino: &mut [u8]) -> Result<usize, Error> {
        llamada::objeto_leer_propiedad(self.bruta, propiedad, destino)
    }

    /// Escribe una propiedad.
    pub fn escribir_propiedad(&self, propiedad: u32, valor: &[u8]) -> Result<(), Error> {
        llamada::objeto_escribir_propiedad(self.bruta, propiedad, valor)
    }

    /// Lee una propiedad numérica (8 bytes).
    pub fn propiedad_u64(&self, propiedad: u32) -> Result<u64, Error> {
        let mut bytes = [0u8; 8];
        let n = self.leer_propiedad(propiedad, &mut bytes)?;
        if n != bytes.len() {
            return Err(Error::FormatoInvalido);
        }
        Ok(u64::from_ne_bytes(bytes))
    }

    /// Escribe una propiedad numérica (8 bytes).
    pub fn fijar_propiedad_u64(&self, propiedad: u32, valor: u64) -> Result<(), Error> {
        self.escribir_propiedad(propiedad, &valor.to_ne_bytes())
    }

    /// Nombre del objeto (hasta 32 bytes UTF-8).
    pub fn nombre(&self) -> Result<String, Error> {
        let mut bytes = [0u8; 32];
        let n = self.leer_propiedad(propiedad::NOMBRE, &mut bytes)?;
        let usados = &bytes[..n.min(bytes.len())];
        let hasta = usados.iter().position(|&b| b == 0).unwrap_or(usados.len());
        Ok(String::from_utf8_lossy(&usados[..hasta]).into_owned())
    }
}

impl Drop for Manija {
    fn drop(&mut self) {
        if self.bruta != interfaz::MANIJA_INVALIDA {
            // Un error al cerrar no tiene arreglo posible desde aquí: la manija
            // ya no es válida o el proceso está terminando.
            let _ = llamada::manija_cerrar(self.bruta);
        }
    }
}

/// Define el tipo envoltorio de un tipo de objeto.
macro_rules! objeto {
    ($(#[$meta:meta])* $nombre:ident, $tipo:expr) => {
        $(#[$meta])*
        #[derive(Debug)]
        pub struct $nombre(Manija);

        impl $nombre {
            /// Tipo de objeto del núcleo que representa este envoltorio.
            pub const TIPO: TipoObjeto = $tipo;

            /// Envuelve una manija que ya se sabe del tipo correcto.
            pub fn desde_manija(manija: Manija) -> $nombre {
                $nombre(manija)
            }

            /// Envuelve la manija si el objeto es del tipo correcto; si no, la devuelve.
            pub fn intentar_desde(manija: Manija) -> Result<$nombre, Manija> {
                match manija.info() {
                    Ok(info) if info.tipo == Self::TIPO => Ok($nombre(manija)),
                    _ => Err(manija),
                }
            }

            /// Toma la propiedad de una manija en bruto de este tipo.
            ///
            /// # Seguridad
            /// Ver `Manija::desde_bruto`.
            pub unsafe fn desde_bruto(bruta: Bruta) -> $nombre {
                // SEGURIDAD: la exige quien llama.
                $nombre(unsafe { Manija::desde_bruto(bruta) })
            }

            /// La manija genérica.
            pub fn manija(&self) -> &Manija {
                &self.0
            }

            /// Deshace el envoltorio y devuelve la manija genérica.
            pub fn en_manija(self) -> Manija {
                self.0
            }
        }

        impl Deref for $nombre {
            type Target = Manija;
            fn deref(&self) -> &Manija {
                &self.0
            }
        }

        impl From<$nombre> for Manija {
            fn from(objeto: $nombre) -> Manija {
                objeto.0
            }
        }
    };
}

objeto!(
    /// Un proceso.
    Proceso,
    TipoObjeto::Proceso
);
objeto!(
    /// Un hilo.
    Hilo,
    TipoObjeto::Hilo
);
objeto!(
    /// Espacio de direcciones de un proceso.
    Espacio,
    TipoObjeto::Espacio
);
objeto!(
    /// Objeto de memoria (páginas anónimas, físicas o provistas por un paginador).
    Memoria,
    TipoObjeto::Memoria
);
objeto!(
    /// Extremo de un canal. Los mensajes se envían y reciben en `canal.rs`.
    Canal,
    TipoObjeto::Canal
);
objeto!(
    /// Puerto: cola de paquetes. Se usa desde `puerto.rs`.
    Puerto,
    TipoObjeto::Puerto
);
objeto!(
    /// Evento: una señal que cualquiera con la manija activa o limpia.
    Evento,
    TipoObjeto::Evento
);
objeto!(
    /// Extremo de un par de eventos: señalar uno se ve en el otro.
    ParEventos,
    TipoObjeto::ParEventos
);
objeto!(
    /// Temporizador.
    Temporizador,
    TipoObjeto::Temporizador
);
objeto!(
    /// Aparato que solo describe ACPI, entregado en exclusiva. Se usa con
    /// `acpi::AparatoAcpi`.
    EntregaAcpi,
    TipoObjeto::AparatoAcpi
);
objeto!(
    /// Interrupción de un aparato o de la plataforma, entregada a modo usuario.
    Interrupcion,
    TipoObjeto::Interrupcion
);
objeto!(
    /// Aparato PCI entregado en exclusiva.
    Aparato,
    TipoObjeto::Aparato
);
objeto!(
    /// Dominio de acceso directo a memoria de un aparato (traducido por la IOMMU).
    DominioDma,
    TipoObjeto::DominioDma
);
objeto!(
    /// Páginas fijadas para DMA: al soltarla se quita la fijación.
    Fijacion,
    TipoObjeto::Fijacion
);
objeto!(
    /// Grupo de procesos con contabilidad y límites.
    Grupo,
    TipoObjeto::Grupo
);
objeto!(
    /// Paginador: provee el contenido de objetos de memoria.
    Paginador,
    TipoObjeto::Paginador
);
objeto!(
    /// Recurso privilegiado (raíz o una parte).
    Recurso,
    TipoObjeto::Recurso
);
objeto!(
    /// Excepción pendiente de un hilo: el hilo sigue detenido hasta soltarla.
    Excepcion,
    TipoObjeto::Excepcion
);
objeto!(
    /// Hilo suspendido: mientras exista, el hilo no corre.
    Suspension,
    TipoObjeto::Suspension
);
objeto!(
    /// Contadores de rendimiento del procesador de un hilo o CPU.
    Contadores,
    TipoObjeto::Contadores
);
objeto!(
    /// Transporte del depurador del núcleo: por él pasan los bytes del
    /// protocolo remoto de gdb o del monitor (`Recurso::depuracion_conectar`).
    /// Se ve `LEGIBLE` cuando el núcleo tiene bytes para entregar. Soltarlo lo
    /// desconecta.
    TransporteDepuracion,
    TipoObjeto::TransporteDepuracion
);
objeto!(
    /// Máquina virtual (AMD-V).
    MaquinaVirtual,
    TipoObjeto::MaquinaVirtual
);
objeto!(
    /// Procesador virtual de una máquina virtual.
    ProcesadorVirtual,
    TipoObjeto::ProcesadorVirtual
);
objeto!(
    /// Respaldo de la memoria anónima: guarda las páginas frías que el núcleo
    /// le entrega y las devuelve cuando alguien las toca. Soltarlo con páginas
    /// guardadas las pierde: antes se usa `retirar`.
    Respaldo,
    TipoObjeto::Respaldo
);

/// Los registros como bytes, para `HiloLeerEstado` y `HiloEscribirEstado`.
fn registros_como_bytes_mut(registros: &mut RegistrosGenerales) -> &mut [u8] {
    // SEGURIDAD: `RegistrosGenerales` es `repr(C)`, de solo `u64` y sin relleno:
    // cualquier secuencia de bytes es un valor válido y se puede ver como bytes.
    unsafe {
        slice::from_raw_parts_mut(
            registros as *mut RegistrosGenerales as *mut u8,
            mem::size_of::<RegistrosGenerales>(),
        )
    }
}

/// Igual que `registros_como_bytes_mut`, de solo lectura.
fn registros_como_bytes(registros: &RegistrosGenerales) -> &[u8] {
    // SEGURIDAD: ver `registros_como_bytes_mut`.
    unsafe {
        slice::from_raw_parts(
            registros as *const RegistrosGenerales as *const u8,
            mem::size_of::<RegistrosGenerales>(),
        )
    }
}

/// Los registros de depuración como bytes (mutable).
fn depuracion_como_bytes_mut(registros: &mut RegistrosDepuracion) -> &mut [u8] {
    // SEGURIDAD: `RegistrosDepuracion` es `repr(C)`, de solo `u64` y sin relleno.
    unsafe {
        slice::from_raw_parts_mut(
            registros as *mut RegistrosDepuracion as *mut u8,
            mem::size_of::<RegistrosDepuracion>(),
        )
    }
}

/// Los registros de depuración como bytes.
fn depuracion_como_bytes(registros: &RegistrosDepuracion) -> &[u8] {
    // SEGURIDAD: ver `depuracion_como_bytes_mut`.
    unsafe {
        slice::from_raw_parts(
            registros as *const RegistrosDepuracion as *const u8,
            mem::size_of::<RegistrosDepuracion>(),
        )
    }
}

// ---------------------------------------------------------------------------
// Proceso
// ---------------------------------------------------------------------------

impl Proceso {
    /// Una manija nueva al proceso actual.
    pub fn actual() -> Result<Proceso, Error> {
        Ok(Proceso(envolver(llamada::proceso_actual()?)))
    }

    /// Crea un proceso en un grupo. Devuelve el proceso y su espacio raíz.
    pub fn crear(
        grupo: &Grupo,
        argumentos: &ArgumentosProceso,
    ) -> Result<(Proceso, Espacio), Error> {
        let (proceso, espacio) = llamada::proceso_crear(grupo.en_bruto(), argumentos)?;
        Ok((Proceso(envolver(proceso)), Espacio(envolver(espacio))))
    }

    /// Crea otro proceso para este mismo programa: comparte la zona anfitriona
    /// y la tabla de manijas de `anfitrion` y trae su propia zona huésped, en
    /// las mismas `ranuras` que `anfitrion`. Se arranca con
    /// `hilo::crear_en(…, primero = true, …)`. Lo paga `grupo`, salvo las
    /// manijas, que las paga el grupo del que creó la tabla.
    ///
    /// Los rangos de reparo, los avisos y los puertos son de cada proceso.
    pub fn crear_huesped(
        grupo: &Grupo,
        nombre: &str,
        anfitrion: &Proceso,
        ranuras: (u32, u32),
    ) -> Result<(Proceso, Espacio), Error> {
        let argumentos = ArgumentosProceso {
            nombre: nombre.as_ptr() as u64,
            largo_nombre: nombre.len() as u64,
            opciones: interfaz::PROCESO_CON_HUESPED
                | interfaz::PROCESO_ANFITRION_COMPARTIDO
                | interfaz::PROCESO_MANIJAS_COMPARTIDAS,
            anfitrion: anfitrion.en_bruto(),
            ranura_huesped_inicio: ranuras.0,
            ranura_huesped_fin: ranuras.1,
        };
        Proceso::crear(grupo, &argumentos)
    }

    /// Arranca el primer hilo del proceso (`entrada` con `rdi = arg0`, `rsi = arg1`).
    pub fn iniciar(
        &self,
        hilo: &Hilo,
        entrada: u64,
        pila: u64,
        arg0: u64,
        arg1: u64,
    ) -> Result<(), Error> {
        llamada::proceso_iniciar(self.en_bruto(), hilo.en_bruto(), entrada, pila, arg0, arg1)
    }

    /// Termina el proceso actual con un código. No vuelve.
    pub fn salir(codigo: i64) -> ! {
        llamada::proceso_salir(codigo)
    }

    /// Termina este proceso.
    pub fn terminar(&self, codigo: i64) -> Result<(), Error> {
        llamada::proceso_terminar(self.en_bruto(), codigo)
    }

    /// Lee memoria del proceso (requiere `DEPURAR`). Devuelve los bytes leídos.
    pub fn leer_memoria(&self, direccion: u64, destino: &mut [u8]) -> Result<usize, Error> {
        llamada::proceso_leer_memoria(self.en_bruto(), direccion, destino)
    }

    /// Escribe memoria del proceso (requiere `DEPURAR`). Devuelve los bytes escritos.
    pub fn escribir_memoria(&self, direccion: u64, datos: &[u8]) -> Result<usize, Error> {
        llamada::proceso_escribir_memoria(self.en_bruto(), direccion, datos)
    }

    /// Carga en el espacio de este proceso el ELF static-pie que ocupa
    /// `[desplazamiento, desplazamiento + largo)` de `memoria`
    /// (`ProcesoCargar`); la memoria la paga el grupo de este proceso.
    pub fn cargar(
        &self,
        memoria: &Memoria,
        desplazamiento: u64,
        largo: u64,
    ) -> Result<interfaz::ProgramaCargado, Error> {
        llamada::proceso_cargar(self.en_bruto(), memoria.en_bruto(), desplazamiento, largo)
    }

    /// Mueve `manija` a la tabla de este proceso con `derechos` (o
    /// `derechos::MISMOS`) (`ProcesoDarManija`; requiere `ESCRIBIR` sobre el
    /// proceso y `TRANSFERIR` sobre la manija) y devuelve su número allí. Si
    /// falla, devuelve el error y la manija, que sigue siendo de este proceso.
    pub fn dar_manija(&self, manija: Manija, derechos: u32) -> Result<Bruta, (Error, Manija)> {
        match llamada::proceso_dar_manija(self.en_bruto(), manija.en_bruto(), derechos) {
            Ok(nueva) => {
                // La manija ya no es de este proceso: no se cierra al soltarla.
                let _ = manija.soltar_sin_cerrar();
                Ok(nueva)
            }
            Err(error) => Err((error, manija)),
        }
    }

    /// Registra el ELF del programa para traducir direcciones a nombres en sus fallos.
    pub fn registrar_simbolos(
        &self,
        memoria: &Memoria,
        desplazamiento: u64,
        largo: u64,
    ) -> Result<(), Error> {
        llamada::proceso_simbolos(self.en_bruto(), memoria.en_bruto(), desplazamiento, largo)
    }

    /// Canal de excepciones del proceso (con `depurador`, el del depurador).
    pub fn canal_excepciones(&self, depurador: bool) -> Result<Canal, Error> {
        let opciones = if depurador {
            interfaz::EXCEPCIONES_DEPURADOR
        } else {
            0
        };
        Ok(Canal(envolver(llamada::proceso_canal_excepciones(
            self.en_bruto(),
            opciones,
        )?)))
    }

    /// Información del proceso.
    pub fn info_proceso(&self) -> Result<InfoProceso, Error> {
        llamada::proceso_info(self.en_bruto())
    }

    /// Crea un hilo (sin arrancar) en este proceso.
    pub fn crear_hilo(&self, nombre: &str) -> Result<Hilo, Error> {
        Ok(Hilo(envolver(llamada::hilo_crear(
            self.en_bruto(),
            nombre,
        )?)))
    }

    /// Código de salida de un proceso terminado.
    pub fn codigo_salida(&self) -> Result<i64, Error> {
        Ok(self.propiedad_u64(propiedad::CODIGO_SALIDA)? as i64)
    }

    /// Identificador del proceso.
    pub fn id(&self) -> Result<u64, Error> {
        self.propiedad_u64(propiedad::ID)
    }

    /// Envía un aviso al proceso (lo recibe un hilo que no lo bloquee).
    pub fn enviar_aviso(&self, numero: u32, dato: u64) -> Result<(), Error> {
        llamada::aviso_enviar_proceso(self.en_bruto(), numero, dato)
    }
}

// ---------------------------------------------------------------------------
// Hilo
// ---------------------------------------------------------------------------

impl Hilo {
    /// Una manija nueva al hilo actual, con todos los derechos.
    pub fn actual() -> Result<Hilo, Error> {
        Ok(Hilo(envolver(llamada::hilo_actual()?)))
    }

    /// La pila sombra de usuario del hilo (`HiloPilaSombra`).
    pub fn pila_sombra(&self) -> Result<InfoPilaSombra, Error> {
        llamada::hilo_pila_sombra(self.en_bruto())
    }

    /// Arranca el hilo en `entrada` con `rdi = arg0`, `rsi = arg1`.
    ///
    /// # Seguridad
    /// Ver `llamada::hilo_iniciar`.
    pub unsafe fn iniciar(
        &self,
        entrada: u64,
        pila: u64,
        arg0: u64,
        arg1: u64,
    ) -> Result<(), Error> {
        // SEGURIDAD: la exige quien llama.
        unsafe { llamada::hilo_iniciar(self.en_bruto(), entrada, pila, arg0, arg1) }
    }

    /// Cede el procesador.
    pub fn ceder() -> Result<(), Error> {
        llamada::hilo_ceder()
    }

    /// Cambia la clase de planificación y su valor.
    pub fn prioridad(&self, clase: ClasePlanificacion, valor: i32) -> Result<(), Error> {
        llamada::hilo_prioridad(self.en_bruto(), clase, valor)
    }

    /// Fija las CPU donde puede correr: bit n de la máscara = CPU n.
    pub fn afinidad(&self, mascara: &[u64]) -> Result<(), Error> {
        llamada::hilo_afinidad(self.en_bruto(), mascara)
    }

    /// De qué nodos sale la memoria que pide (`politica_nodos`).
    pub fn politica_de_memoria(&self, modo: u64, nodos: u64) -> Result<(), Error> {
        llamada::memoria_politica(self.en_bruto(), modo, nodos)
    }

    /// Registros generales del hilo (debe estar suspendido o detenido).
    pub fn leer_registros(&self) -> Result<RegistrosGenerales, Error> {
        let mut registros = RegistrosGenerales::default();
        llamada::hilo_leer_estado(
            self.en_bruto(),
            interfaz::ESTADO_GENERAL,
            registros_como_bytes_mut(&mut registros),
        )?;
        Ok(registros)
    }

    /// Escribe los registros generales del hilo (debe estar suspendido o detenido).
    pub fn escribir_registros(&self, registros: &RegistrosGenerales) -> Result<(), Error> {
        llamada::hilo_escribir_estado(
            self.en_bruto(),
            interfaz::ESTADO_GENERAL,
            registros_como_bytes(registros),
        )
    }

    /// Registros de depuración del hilo.
    pub fn leer_registros_depuracion(&self) -> Result<RegistrosDepuracion, Error> {
        let mut registros = RegistrosDepuracion::default();
        llamada::hilo_leer_estado(
            self.en_bruto(),
            interfaz::ESTADO_DEPURACION,
            depuracion_como_bytes_mut(&mut registros),
        )?;
        Ok(registros)
    }

    /// Escribe los registros de depuración del hilo.
    pub fn escribir_registros_depuracion(
        &self,
        registros: &RegistrosDepuracion,
    ) -> Result<(), Error> {
        llamada::hilo_escribir_estado(
            self.en_bruto(),
            interfaz::ESTADO_DEPURACION,
            depuracion_como_bytes(registros),
        )
    }

    /// Lee un tipo de estado (`ESTADO_*`) en bruto.
    pub fn leer_estado(&self, tipo_estado: u32, destino: &mut [u8]) -> Result<(), Error> {
        llamada::hilo_leer_estado(self.en_bruto(), tipo_estado, destino)
    }

    /// Escribe un tipo de estado (`ESTADO_*`) en bruto.
    pub fn escribir_estado(&self, tipo_estado: u32, origen: &[u8]) -> Result<(), Error> {
        llamada::hilo_escribir_estado(self.en_bruto(), tipo_estado, origen)
    }

    /// Suspende el hilo mientras exista la `Suspension` devuelta.
    pub fn suspender(&self) -> Result<Suspension, Error> {
        Ok(Suspension(envolver(llamada::hilo_suspender(
            self.en_bruto(),
        )?)))
    }

    /// Información del hilo.
    pub fn info_hilo(&self) -> Result<InfoHilo, Error> {
        llamada::hilo_info(self.en_bruto())
    }

    /// Canal de excepciones del hilo.
    pub fn canal_excepciones(&self) -> Result<Canal, Error> {
        Ok(Canal(envolver(llamada::hilo_canal_excepciones(
            self.en_bruto(),
        )?)))
    }

    /// Envía un aviso al hilo (requiere `AVISAR`).
    pub fn enviar_aviso(&self, numero: u32, dato: u64) -> Result<(), Error> {
        llamada::aviso_enviar(self.en_bruto(), numero, dato)
    }

    /// Obliga al hilo, si está en modo huésped, a salir de él.
    pub fn expulsar_huesped(&self) -> Result<(), Error> {
        llamada::huesped_expulsar(self.en_bruto())
    }

    /// Base de FS del hilo.
    pub fn base_fs(&self) -> Result<u64, Error> {
        self.propiedad_u64(propiedad::BASE_FS)
    }

    /// Fija la base de FS del hilo.
    pub fn fijar_base_fs(&self, base: u64) -> Result<(), Error> {
        self.fijar_propiedad_u64(propiedad::BASE_FS, base)
    }

    /// Base de GS del hilo.
    pub fn base_gs(&self) -> Result<u64, Error> {
        self.propiedad_u64(propiedad::BASE_GS)
    }

    /// Fija la base de GS del hilo.
    pub fn fijar_base_gs(&self, base: u64) -> Result<(), Error> {
        self.fijar_propiedad_u64(propiedad::BASE_GS, base)
    }

    /// Identificador del hilo.
    pub fn id(&self) -> Result<u64, Error> {
        self.propiedad_u64(propiedad::ID)
    }
}

// ---------------------------------------------------------------------------
// Grupo
// ---------------------------------------------------------------------------

impl Grupo {
    /// Crea un grupo dentro de este.
    pub fn crear_hijo(&self, opciones: u32) -> Result<Grupo, Error> {
        Ok(Grupo(envolver(llamada::grupo_crear(
            self.en_bruto(),
            opciones,
        )?)))
    }

    /// Cambia un límite del grupo (ver `interfaz::limite`).
    pub fn limite(&self, limite: u32, valor: u64) -> Result<(), Error> {
        llamada::grupo_limite(self.en_bruto(), limite, valor)
    }

    /// Termina todos los procesos del grupo y de sus hijos.
    pub fn terminar(&self, codigo: i64) -> Result<(), Error> {
        llamada::grupo_terminar(self.en_bruto(), codigo)
    }

    /// Información del grupo.
    pub fn info_grupo(&self) -> Result<InfoGrupo, Error> {
        llamada::grupo_info(self.en_bruto())
    }

    /// Canal de excepciones de los procesos del grupo.
    pub fn canal_excepciones(&self) -> Result<Canal, Error> {
        Ok(Canal(envolver(llamada::grupo_canal_excepciones(
            self.en_bruto(),
        )?)))
    }
}

// ---------------------------------------------------------------------------
// Memoria y espacio
// ---------------------------------------------------------------------------

impl Memoria {
    /// De qué nodos salen sus páginas nuevas (`politica_nodos`).
    pub fn politica(&self, modo: u64, nodos: u64) -> Result<(), Error> {
        llamada::memoria_politica(self.en_bruto(), modo, nodos)
    }

    /// Crea un objeto de memoria anónima de `tamano` bytes.
    pub fn crear(tamano: u64) -> Result<Memoria, Error> {
        Ok(Memoria(envolver(llamada::memoria_crear(tamano, 0)?)))
    }

    /// Crea un objeto de memoria anónima que se puede redimensionar.
    pub fn crear_redimensionable(tamano: u64) -> Result<Memoria, Error> {
        Ok(Memoria(envolver(llamada::memoria_crear(
            tamano,
            interfaz::MEMORIA_REDIMENSIONABLE,
        )?)))
    }

    /// Objeto de memoria sobre memoria física (MMIO, framebuffer).
    pub fn fisica(recurso: &Recurso, fisica: u64, largo: u64) -> Result<Memoria, Error> {
        Ok(Memoria(envolver(llamada::memoria_fisica(
            recurso.en_bruto(),
            fisica,
            largo,
        )?)))
    }

    /// Objeto de memoria físicamente contigua para un dominio DMA.
    pub fn contigua(dominio: &DominioDma, largo: u64, opciones: u32) -> Result<Memoria, Error> {
        Ok(Memoria(envolver(llamada::memoria_contigua(
            dominio.en_bruto(),
            largo,
            opciones,
        )?)))
    }

    /// Lee del objeto a partir de `desplazamiento`.
    pub fn leer(&self, desplazamiento: u64, destino: &mut [u8]) -> Result<(), Error> {
        llamada::memoria_leer(self.en_bruto(), destino, desplazamiento)
    }

    /// Escribe en el objeto a partir de `desplazamiento`.
    pub fn escribir(&self, desplazamiento: u64, origen: &[u8]) -> Result<(), Error> {
        llamada::memoria_escribir(self.en_bruto(), origen, desplazamiento)
    }

    /// Tamaño del objeto en bytes.
    pub fn tamano(&self) -> Result<u64, Error> {
        llamada::memoria_tamano(self.en_bruto())
    }

    /// Bytes que ocupan las páginas de un rango: las que nunca se tocaron no cuentan.
    pub fn ocupada(&self, desplazamiento: u64, largo: u64) -> Result<u64, Error> {
        llamada::memoria_ocupada(self.en_bruto(), desplazamiento, largo)
    }

    /// Cambia el tamaño (objetos redimensionables).
    pub fn redimensionar(&self, tamano: u64) -> Result<(), Error> {
        llamada::memoria_redimensionar(self.en_bruto(), tamano)
    }

    /// Opera sobre un rango del objeto.
    pub fn operar(
        &self,
        operacion: OperacionMemoria,
        desplazamiento: u64,
        largo: u64,
    ) -> Result<(), Error> {
        llamada::memoria_operar(self.en_bruto(), operacion, desplazamiento, largo)
    }

    /// Clona un rango del objeto (`CLON_COPIA_AL_ESCRIBIR` o `CLON_REBANADA`).
    pub fn clonar(&self, opciones: u32, desplazamiento: u64, largo: u64) -> Result<Memoria, Error> {
        Ok(Memoria(envolver(llamada::memoria_clonar(
            self.en_bruto(),
            opciones,
            desplazamiento,
            largo,
        )?)))
    }

    /// Fija la política de caché del objeto.
    pub fn cache(&self, politica: Cache) -> Result<(), Error> {
        llamada::memoria_cache(self.en_bruto(), politica)
    }
}

impl Espacio {
    /// Mapea un rango de `memoria` en el espacio y devuelve la dirección.
    /// `opciones` combina `mapeo::*`; sin `mapeo::FIJA`, `sugerencia` solo
    /// orienta al núcleo (0 = ninguna).
    ///
    /// # Seguridad
    /// Ver `llamada::espacio_mapear`.
    pub unsafe fn mapear(
        &self,
        opciones: u32,
        sugerencia: u64,
        memoria: &Memoria,
        desplazamiento: u64,
        largo: u64,
    ) -> Result<usize, Error> {
        // SEGURIDAD: la exige quien llama.
        unsafe {
            llamada::espacio_mapear(
                self.en_bruto(),
                opciones,
                sugerencia,
                memoria.en_bruto(),
                desplazamiento,
                largo,
            )
        }
    }

    /// Desmapea un rango.
    ///
    /// # Seguridad
    /// Ver `llamada::espacio_desmapear`.
    pub unsafe fn desmapear(&self, direccion: u64, largo: u64) -> Result<(), Error> {
        // SEGURIDAD: la exige quien llama.
        unsafe { llamada::espacio_desmapear(self.en_bruto(), direccion, largo) }
    }

    /// Cambia los permisos de un rango.
    ///
    /// # Seguridad
    /// Ver `llamada::espacio_proteger`.
    pub unsafe fn proteger(&self, direccion: u64, largo: u64, permisos: u32) -> Result<(), Error> {
        // SEGURIDAD: la exige quien llama.
        unsafe { llamada::espacio_proteger(self.en_bruto(), direccion, largo, permisos) }
    }

    /// Opera sobre un rango del espacio.
    ///
    /// # Seguridad
    /// Ver `llamada::espacio_operar`.
    pub unsafe fn operar(
        &self,
        operacion: OperacionMemoria,
        direccion: u64,
        largo: u64,
    ) -> Result<(), Error> {
        // SEGURIDAD: la exige quien llama.
        unsafe { llamada::espacio_operar(self.en_bruto(), operacion, direccion, largo) }
    }

    /// Región del espacio que contiene la dirección.
    pub fn consultar(&self, direccion: u64) -> Result<InfoRegion, Error> {
        llamada::espacio_consultar(self.en_bruto(), direccion)
    }

    /// Bytes residentes de lo mapeado en ese rango.
    pub fn residentes(&self, direccion: u64, largo: u64) -> Result<u64, Error> {
        llamada::espacio_residentes(self.en_bruto(), direccion, largo)
    }
}

impl Paginador {
    /// Crea un paginador.
    pub fn crear(opciones: u32) -> Result<Paginador, Error> {
        Ok(Paginador(envolver(llamada::paginador_crear(opciones)?)))
    }

    /// Crea un objeto de memoria cuyo contenido provee este paginador; las
    /// peticiones llegan como paquetes al puerto con la clave dada.
    pub fn crear_memoria(
        &self,
        puerto: &Puerto,
        clave: u64,
        tamano: u64,
        opciones: u32,
    ) -> Result<Memoria, Error> {
        Ok(Memoria(envolver(llamada::paginador_crear_memoria(
            self.en_bruto(),
            puerto.en_bruto(),
            clave,
            tamano,
            opciones,
        )?)))
    }

    /// Entrega páginas: las mueve de `fuente` a la memoria paginada.
    pub fn proveer(
        &self,
        memoria: &Memoria,
        desplazamiento: u64,
        largo: u64,
        fuente: &Memoria,
        desplazamiento_fuente: u64,
    ) -> Result<(), Error> {
        llamada::paginador_proveer(
            self.en_bruto(),
            memoria.en_bruto(),
            desplazamiento,
            largo,
            fuente.en_bruto(),
            desplazamiento_fuente,
        )
    }

    /// Operación del paginador sobre un rango de la memoria paginada.
    pub fn operar(
        &self,
        memoria: &Memoria,
        operacion: OperacionPaginador,
        desplazamiento: u64,
        largo: u64,
        dato: u64,
    ) -> Result<(), Error> {
        llamada::paginador_operar(
            self.en_bruto(),
            memoria.en_bruto(),
            operacion,
            desplazamiento,
            largo,
            dato,
        )
    }
}

// ---------------------------------------------------------------------------
// Canal (solo creación; los mensajes están en `canal.rs`), eventos y temporizador
// ---------------------------------------------------------------------------

impl Canal {
    /// Crea un canal y devuelve sus dos extremos.
    pub fn crear() -> Result<(Canal, Canal), Error> {
        let (a, b) = llamada::canal_crear()?;
        Ok((Canal(envolver(a)), Canal(envolver(b))))
    }
}

impl Evento {
    /// Crea un evento.
    pub fn crear() -> Result<Evento, Error> {
        Ok(Evento(envolver(llamada::evento_crear()?)))
    }

    /// Activa `SENALADO`.
    pub fn activar(&self) -> Result<(), Error> {
        self.senalar(0, interfaz::senales::SENALADO)
    }

    /// Limpia `SENALADO`.
    pub fn desactivar(&self) -> Result<(), Error> {
        self.senalar(interfaz::senales::SENALADO, 0)
    }
}

impl ParEventos {
    /// Crea un par de eventos.
    pub fn crear() -> Result<(ParEventos, ParEventos), Error> {
        let (a, b) = llamada::par_eventos_crear()?;
        Ok((ParEventos(envolver(a)), ParEventos(envolver(b))))
    }
}

impl Temporizador {
    /// Crea un temporizador que solo activa `VENCIDO`.
    pub fn crear() -> Result<Temporizador, Error> {
        Ok(Temporizador(envolver(llamada::temporizador_crear(
            0,
            interfaz::MANIJA_INVALIDA,
            0,
        )?)))
    }

    /// Crea un temporizador que además envía el aviso `numero_aviso` a `hilo`
    /// (manija con derecho `AVISAR`) en cada vencimiento.
    pub fn crear_con_aviso(hilo: &Hilo, numero_aviso: u32) -> Result<Temporizador, Error> {
        Ok(Temporizador(envolver(llamada::temporizador_crear(
            interfaz::TEMPORIZADOR_AVISA,
            hilo.en_bruto(),
            numero_aviso,
        )?)))
    }

    /// Arma el temporizador para un instante monotónico absoluto, con holgura en ns.
    pub fn armar(&self, plazo: Instante, holgura_ns: u64) -> Result<(), Error> {
        llamada::temporizador_armar(self.en_bruto(), plazo, holgura_ns)
    }

    /// Cancela el temporizador.
    pub fn cancelar(&self) -> Result<(), Error> {
        llamada::temporizador_cancelar(self.en_bruto())
    }
}

impl Excepcion {
    /// Marca la excepción como resuelta: al soltarla, el hilo continúa.
    pub fn resolver(&self) -> Result<(), Error> {
        self.fijar_propiedad_u64(interfaz::PROPIEDAD_EXCEPCION_RESUELTA, 1)
    }

    /// 1 = primera oportunidad (la ve el depurador antes que nadie), 2 = segunda.
    pub fn oportunidad(&self) -> Result<u64, Error> {
        self.propiedad_u64(interfaz::PROPIEDAD_EXCEPCION_OPORTUNIDAD)
    }
}

// ---------------------------------------------------------------------------
// Aparatos
// ---------------------------------------------------------------------------

impl Aparato {
    /// Información del aparato PCI número `indice` (desde 0); `NoEncontrado` al terminar.
    pub fn enumerar(recurso: &Recurso, indice: u32) -> Result<InfoAparato, Error> {
        llamada::aparato_enumerar(recurso.en_bruto(), indice)
    }

    /// La ranura número `indice` (desde 0); `NoEncontrado` al terminar.
    pub fn enumerar_ranura(recurso: &Recurso, indice: u32) -> Result<InfoRanura, Error> {
        llamada::aparato_ranura(recurso.en_bruto(), interfaz::operacion_ranura::ENUMERAR, indice, 0, 0)
    }

    /// Manda la ranura `direccion` (`operacion_ranura::*`). Apagar y expulsar
    /// avisan a los dueños y los esperan hasta `plazo`; con `forzar` se hace
    /// aunque no suelten.
    pub fn mandar_ranura(recurso: &Recurso, direccion: u32, operacion: u32, plazo: Instante, forzar: bool) -> Result<InfoRanura, Error> {
        let opciones = if forzar { interfaz::RANURA_FORZAR } else { 0 };
        llamada::aparato_ranura(recurso.en_bruto(), operacion, direccion, plazo, opciones)
    }

    /// Tamaños que admite un BAR redimensionable de la función `direccion`.
    pub fn tamanos_bar(recurso: &Recurso, direccion: u32, bar: u32) -> Result<InfoBarRedimensionable, Error> {
        llamada::aparato_bar_tamano(recurso.en_bruto(), direccion, bar, 0)
    }

    /// Cambia el tamaño de un BAR de una función que nadie tiene.
    pub fn cambiar_tamano_bar(recurso: &Recurso, direccion: u32, bar: u32, tamano: u64) -> Result<InfoBarRedimensionable, Error> {
        if tamano == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        llamada::aparato_bar_tamano(recurso.en_bruto(), direccion, bar, tamano)
    }

    /// Funciones virtuales (SR-IOV) de la función física `direccion`.
    pub fn virtuales(recurso: &Recurso, direccion: u32) -> Result<InfoFuncionesVirtuales, Error> {
        llamada::aparato_virtuales(recurso.en_bruto(), direccion, interfaz::CONSULTAR_VIRTUALES)
    }

    /// Deja `cantidad` funciones virtuales en la función física `direccion`.
    pub fn fijar_virtuales(recurso: &Recurso, direccion: u32, cantidad: u16) -> Result<InfoFuncionesVirtuales, Error> {
        llamada::aparato_virtuales(recurso.en_bruto(), direccion, u64::from(cantidad))
    }

    /// Suscribe el puerto a los avisos de aparatos (`paquete::APARATO`) con
    /// esa clave. Devuelve la generación actual.
    pub fn suscribir_eventos(recurso: &Recurso, puerto: &Puerto, clave: u64) -> Result<u64, Error> {
        llamada::aparato_eventos(recurso.en_bruto(), puerto.en_bruto(), clave)
    }

    /// Obtiene el aparato en exclusiva. `direccion` = segmento << 16 | bus << 8 | dispositivo << 3 | función.
    pub fn obtener(recurso: &Recurso, direccion: u32) -> Result<Aparato, Error> {
        Ok(Aparato(envolver(llamada::aparato_obtener(
            recurso.en_bruto(),
            direccion,
        )?)))
    }

    /// Lee el espacio de configuración (`ancho` = 1, 2 o 4 bytes).
    pub fn config_leer(&self, desplazamiento: u32, ancho: u32) -> Result<u64, Error> {
        llamada::aparato_config_leer(self.en_bruto(), desplazamiento, ancho)
    }

    /// Escribe el espacio de configuración.
    pub fn config_escribir(
        &self,
        desplazamiento: u32,
        ancho: u32,
        valor: u64,
    ) -> Result<(), Error> {
        llamada::aparato_config_escribir(self.en_bruto(), desplazamiento, ancho, valor)
    }

    /// Memoria MMIO del BAR y su tamaño; `None` en lugar de memoria si el BAR es
    /// de puertos E/S (el núcleo ya habilitó esos puertos al proceso).
    pub fn bar(&self, numero_bar: u32) -> Result<(Option<Memoria>, u64), Error> {
        let (bruta, tamano) = llamada::aparato_bar(self.en_bruto(), numero_bar)?;
        let memoria = if bruta == interfaz::MANIJA_INVALIDA {
            None
        } else {
            Some(Memoria(envolver(bruta)))
        };
        Ok((memoria, tamano))
    }

    /// Interrupción del aparato en el modo y con el índice dados.
    pub fn interrupcion(&self, modo: ModoInterrupcion, indice: u32) -> Result<Interrupcion, Error> {
        Ok(Interrupcion(envolver(llamada::aparato_interrupcion(
            self.en_bruto(),
            modo,
            indice,
        )?)))
    }

    /// Dominio DMA del aparato (aislado por la IOMMU).
    pub fn dominio_dma(&self) -> Result<DominioDma, Error> {
        Ok(DominioDma(envolver(llamada::aparato_dominio_dma(
            self.en_bruto(),
        )?)))
    }

    /// Dónde empieza en la memoria física un rango de una memoria contigua.
    pub fn direccion_fisica(&self, memoria: &Memoria, desplazamiento: u64, largo: u64) -> Result<u64, Error> {
        llamada::aparato_direccion_fisica(self.en_bruto(), memoria.en_bruto(), desplazamiento, largo)
    }

    /// Habilita o quita el acceso del aparato al bus (bus master).
    pub fn bus_maestro(&self, habilitar: bool) -> Result<(), Error> {
        llamada::aparato_bus_maestro(self.en_bruto(), habilitar)
    }

    /// Suscribe el puerto a los errores de PCIe de este aparato
    /// (`paquete::APARATO` con `ERROR_CORREGIBLE`, `ERROR_NO_CORREGIBLE` y
    /// `RECUPERACION`; `datos[1]` = secuencia propia desde 1). Dura lo que la entrega.
    pub fn suscribir_errores(&self, puerto: &Puerto, clave: u64) -> Result<u64, Error> {
        llamada::aparato_errores(self.en_bruto(), puerto.en_bruto(), clave)
    }

    /// Reinicia el aparato.
    pub fn reiniciar(&self) -> Result<(), Error> {
        llamada::aparato_reiniciar(self.en_bruto())
    }

    /// Corre `reiniciar`, que hace que el aparato se reinicie con sus propios
    /// registros y espera lo que tarde, y le repone su configuración PCI. Las
    /// interrupciones y el bus maestro se piden de nuevo; la memoria de sus BAR ya
    /// mapeada sigue valiendo. El segundo resultado es lo que devolvió `reiniciar`.
    pub fn reinicio_propio<T>(&self, reiniciar: impl FnOnce() -> T) -> Result<T, Error> {
        llamada::aparato_reinicio_propio(self.en_bruto(), false)?;
        let hecho = reiniciar();
        llamada::aparato_reinicio_propio(self.en_bruto(), true)?;
        Ok(hecho)
    }

    /// Vectores de interrupción disponibles en el modo.
    pub fn capacidad_interrupciones(&self, modo: ModoInterrupcion) -> Result<u32, Error> {
        llamada::aparato_capacidad_interrupciones(self.en_bruto(), modo)
    }
}

impl DominioDma {
    /// Fija páginas de `memoria` para DMA. Escribe en `direcciones_bus` una
    /// dirección por página (una sola con `FIJAR_CONTIGUO` en `opciones`).
    pub fn fijar(
        &self,
        memoria: &Memoria,
        desplazamiento: u64,
        largo: u64,
        permisos: u32,
        opciones: u32,
        direcciones_bus: &mut [u64],
    ) -> Result<Fijacion, Error> {
        Ok(Fijacion(envolver(llamada::dominio_fijar(
            self.en_bruto(),
            memoria.en_bruto(),
            desplazamiento,
            largo,
            permisos,
            opciones,
            direcciones_bus,
        )?)))
    }
}

impl Interrupcion {
    /// Interrupción de la plataforma (líneas ISA, SCI, GPE…).
    pub fn plataforma(
        recurso: &Recurso,
        descripcion: &PlataformaInterrupcion,
    ) -> Result<Interrupcion, Error> {
        Ok(Interrupcion(envolver(llamada::interrupcion_plataforma(
            recurso.en_bruto(),
            descripcion,
        )?)))
    }

    /// Espera el disparo y devuelve su instante monotónico.
    pub fn esperar_disparo(&self, plazo: Instante) -> Result<Instante, Error> {
        llamada::interrupcion_esperar(self.en_bruto(), plazo)
    }

    /// Confirma la interrupción y la vuelve a habilitar.
    pub fn confirmar(&self) -> Result<(), Error> {
        llamada::interrupcion_confirmar(self.en_bruto())
    }

    /// Cada disparo encola un paquete `paquete::INTERRUPCION` en el puerto.
    pub fn vincular(&self, puerto: &Puerto, clave: u64) -> Result<(), Error> {
        llamada::interrupcion_vincular(self.en_bruto(), puerto.en_bruto(), clave)
    }

    /// Fija las CPU que reciben el vector: bit n de la máscara = CPU n.
    pub fn afinidad(&self, mascara: &[u64]) -> Result<(), Error> {
        llamada::interrupcion_afinidad(self.en_bruto(), mascara)
    }
}

// ---------------------------------------------------------------------------
// Recurso
// ---------------------------------------------------------------------------

/// Pide un dato de tamaño variable con un búfer que crece mientras el núcleo
/// diga que no cabe.
fn con_bufer_creciente(
    mut pedir: impl FnMut(&mut [u8]) -> Result<usize, llamada::ErrorBufer>,
) -> Result<Vec<u8>, Error> {
    let mut capacidad = 4096usize;
    loop {
        let mut bufer = vec![0u8; capacidad];
        match pedir(&mut bufer) {
            Ok(n) => {
                bufer.truncate(n.min(capacidad));
                return Ok(bufer);
            }
            Err(e) if e.es_bufer_chico() => {
                let necesario = usize::try_from(e.extra).map_err(|_| Error::SinMemoria)?;
                if necesario <= capacidad {
                    return Err(Error::BuferChico);
                }
                capacidad = necesario;
            }
            Err(e) => return Err(e.error),
        }
    }
}

/// Nombre completo de una variable de UEFI, como lo da `Recurso::variables_efi`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariableEfi {
    /// Nombre en unidades UTF-16, sin el 0 final.
    pub nombre: Vec<u16>,
    pub guid: GuidEfi,
}

impl VariableEfi {
    /// El nombre como texto (lo que no es UTF-16 válido sale como �).
    pub fn texto(&self) -> String {
        String::from_utf16_lossy(&self.nombre)
    }
}

/// Un nombre de variable de texto en unidades UTF-16.
fn utf16(nombre: &str) -> Vec<u16> {
    nombre.encode_utf16().collect()
}

impl TransporteDepuracion {
    /// Entrega `entrada` al depurador y saca su salida (ver
    /// `llamada::depuracion_intercambiar`). Devuelve (bytes en `salida`,
    /// bytes de `entrada` tomados). Cada llamada es señal de vida del
    /// transporte.
    pub fn intercambiar(&self, entrada: &[u8], salida: &mut [u8], espera_ns: u64) -> Result<(usize, usize), Error> {
        llamada::depuracion_intercambiar(self.en_bruto(), entrada, salida, espera_ns)
    }
}

impl Recurso {
    /// Lee una variable de UEFI: sus datos y sus atributos (`variable_efi::*`).
    /// Pide el recurso `VariablesEfi` (o el raíz).
    pub fn variable_efi_leer(&self, nombre: &str, guid: &GuidEfi) -> Result<(Vec<u8>, u32), Error> {
        let recurso = self.en_bruto();
        let nombre = utf16(nombre);
        let mut atributos = 0;
        let datos = con_bufer_creciente(|bufer| {
            let (n, a) = llamada::efi_variable_leer(recurso, &nombre, guid, bufer)?;
            atributos = a;
            Ok(n)
        })?;
        Ok((datos, atributos))
    }

    /// Crea o reemplaza una variable de UEFI con `atributos`
    /// (`variable_efi::COMUN` para una variable común que sobrevive al apagado).
    pub fn variable_efi_escribir(
        &self,
        nombre: &str,
        guid: &GuidEfi,
        atributos: u32,
        datos: &[u8],
    ) -> Result<(), Error> {
        llamada::efi_variable_escribir(self.en_bruto(), &utf16(nombre), guid, atributos, datos)
    }

    /// Borra una variable de UEFI.
    pub fn variable_efi_borrar(&self, nombre: &str, guid: &GuidEfi) -> Result<(), Error> {
        llamada::efi_variable_borrar(self.en_bruto(), &utf16(nombre), guid)
    }

    /// Todas las variables de UEFI visibles, en el orden del firmware.
    pub fn variables_efi(&self) -> Result<Vec<VariableEfi>, Error> {
        let recurso = self.en_bruto();
        let mut todas: Vec<VariableEfi> = Vec::new();
        let mut bufer = vec![0u16; 256];
        loop {
            let anterior = todas.last().map(|v| (v.nombre.as_slice(), &v.guid));
            match llamada::efi_variable_siguiente(recurso, anterior, &mut bufer) {
                Ok((n, guid)) => todas.push(VariableEfi { nombre: bufer[..n].to_vec(), guid }),
                Err(e) if e.es_bufer_chico() => {
                    let necesario = usize::try_from(e.extra).map_err(|_| Error::SinMemoria)?;
                    if necesario <= bufer.len() {
                        return Err(Error::BuferChico);
                    }
                    bufer.resize(necesario, 0);
                }
                Err(e) if e.error == Error::NoEncontrado => return Ok(todas),
                Err(e) => return Err(e.error),
            }
        }
    }

    /// Espacio del almacén de variables de UEFI para variables con `atributos`.
    pub fn variables_efi_info(&self, atributos: u32) -> Result<InfoVariablesEfi, Error> {
        llamada::efi_variables_info(self.en_bruto(), atributos)
    }

    /// Contadores de errores de hardware (recurso `ErroresHardware`).
    pub fn contadores_errores(&self) -> Result<ContadoresErrores, Error> {
        llamada::errores_contadores(self.en_bruto())
    }

    /// Suscribe el puerto a los avisos `ERROR_MEMORIA`. Devuelve la generación actual.
    pub fn suscribir_errores(&self, puerto: &Puerto, clave: u64) -> Result<u64, Error> {
        llamada::errores_suscribir(self.en_bruto(), puerto.en_bruto(), clave)
    }

    /// Estado de los errores de PCIe (AER) de la función con esa dirección.
    pub fn estado_aer(&self, direccion: u32) -> Result<EstadoAer, Error> {
        llamada::errores_aer(self.en_bruto(), direccion)
    }

    /// Deriva un recurso con solo una parte del raíz.
    pub fn derivar(&self, tipo: TipoRecurso) -> Result<Recurso, Error> {
        Ok(Recurso(envolver(llamada::recurso_derivar(
            self.en_bruto(),
            tipo,
        )?)))
    }

    /// Lee el registro del núcleo desde una secuencia. Devuelve los bytes leídos
    /// y la siguiente secuencia.
    pub fn registro_leer(
        &self,
        desde_secuencia: u64,
        destino: &mut [u8],
    ) -> Result<(usize, u64), Error> {
        llamada::registro_leer(self.en_bruto(), desde_secuencia, destino)
    }

    /// Copia eventos del registro de seguridad desde la secuencia `desde`.
    /// Devuelve (copiados, secuencia desde la que seguir). Pide el recurso
    /// `Seguridad` (o el raíz).
    pub fn seguridad_leer(&self, desde: u64, destino: &mut [EventoSeguridad]) -> Result<(usize, u64), Error> {
        llamada::seguridad_leer(self.en_bruto(), desde, destino)
    }

    /// Suscribe `puerto` a los eventos de seguridad con `clave`. Devuelve la
    /// secuencia del próximo evento.
    pub fn seguridad_suscribir(&self, puerto: &crate::Puerto, clave: u64) -> Result<u64, Error> {
        llamada::seguridad_suscribir(self.en_bruto(), puerto.en_bruto(), clave)
    }

    /// Estado de las protecciones del núcleo.
    pub fn seguridad_info(&self) -> Result<InfoSeguridad, Error> {
        llamada::seguridad_info(self.en_bruto())
    }

    /// Corre una prueba de protección del núcleo (`prueba_seguridad::*`).
    pub fn seguridad_probar(&self, prueba: u32, argumento: u64) -> Result<u64, Error> {
        llamada::seguridad_probar(self.en_bruto(), prueba, argumento)
    }

    /// Protecciones de la base (`proteccion_base::*`) que `proceso` (`None` =
    /// este) tiene levantadas, y las que el núcleo sabe levantar. Pide el
    /// recurso `Ancla` (o el raíz), como las tres que siguen.
    pub fn ancla_info(&self, proceso: Option<&Proceso>) -> Result<(u32, u32), Error> {
        llamada::ancla_info(self.en_bruto(), proceso.map_or(interfaz::MANIJA_INVALIDA, |p| p.en_bruto()))
    }

    /// Deja levantadas para `proceso` (`None` = este) justo las protecciones
    /// de `mascara`; 0 las vuelve a poner todas. Devuelve las que tenía.
    pub fn ancla_levantar(&self, proceso: Option<&Proceso>, mascara: u32) -> Result<u32, Error> {
        llamada::ancla_levantar(self.en_bruto(), proceso.map_or(interfaz::MANIJA_INVALIDA, |p| p.en_bruto()), mascara)
    }

    /// Lee un MSR en la CPU `cpu`; este proceso debe tener levantada
    /// `proteccion_base::REGISTROS`. `Hardware` si no existe.
    pub fn msr_leer(&self, cpu: u32, registro: u32) -> Result<u64, Error> {
        llamada::msr_leer(self.en_bruto(), cpu, registro)
    }

    /// Escribe un MSR en la CPU `cpu`, con lo mismo que pide `msr_leer`.
    pub fn msr_escribir(&self, cpu: u32, registro: u32, valor: u64) -> Result<(), Error> {
        llamada::msr_escribir(self.en_bruto(), cpu, registro, valor)
    }

    /// Pide al núcleo un volcado de prueba (`prueba_seguridad::VOLCADO`):
    /// memoria de solo lectura con el formato de `comun::volcado`.
    pub fn seguridad_volcado_prueba(&self) -> Result<Memoria, Error> {
        let manija = llamada::seguridad_probar(self.en_bruto(), interfaz::prueba_seguridad::VOLCADO, 0)?;
        let bruta = Bruta::try_from(manija).map_err(|_| Error::Interno)?;
        Ok(Memoria(envolver(bruta)))
    }

    /// Fija la hora de pared (ns desde 1970).
    pub fn fijar_hora_pared(&self, ns_desde_1970: i64) -> Result<(), Error> {
        llamada::reloj_pared_fijar(self.en_bruto(), ns_desde_1970)
    }

    /// Corrige la velocidad del reloj de pared en partes por mil millones.
    pub fn ajustar_reloj_pared(&self, ppb: i64) -> Result<(), Error> {
        llamada::reloj_pared_ajustar(self.en_bruto(), ppb)
    }

    /// Guarda la hora de pared en el RTC (UTC).
    pub fn guardar_reloj_pared(&self) -> Result<(), Error> {
        llamada::reloj_pared_guardar(self.en_bruto())
    }

    /// Habilita o quita puertos E/S para este proceso.
    pub fn puertos_es(&self, inicio: u16, cantidad: u32, habilitar: bool) -> Result<(), Error> {
        llamada::puertos_es(self.en_bruto(), inicio, cantidad, habilitar)
    }

    /// Memoria del framebuffer del firmware y su descripción.
    pub fn pantalla(&self) -> Result<(Memoria, InfoPantalla), Error> {
        let (bruta, info) = llamada::pantalla_obtener(self.en_bruto())?;
        Ok((Memoria(envolver(bruta)), info))
    }

    /// El dueño de la pantalla dice qué superficie se ve ahora (memoria de un
    /// BAR del aparato de pantalla, desde un desplazamiento): la consola y la
    /// pantalla de fallos del núcleo dibujan en ella. `None`: la que dejó el
    /// firmware.
    pub fn cambiar_pantalla(&self, superficie: Option<(&Memoria, u64, &InfoPantalla)>) -> Result<(), Error> {
        match superficie {
            Some((memoria, desplazamiento, info)) => {
                llamada::pantalla_cambiar(self.en_bruto(), memoria.en_bruto(), desplazamiento, info)
            }
            None => llamada::pantalla_cambiar(self.en_bruto(), interfaz::MANIJA_INVALIDA, 0, &InfoPantalla::default()),
        }
    }

    /// Copia una tabla ACPI por su firma (`b"FACP"`, `b"APIC"`…) e índice.
    pub fn acpi_tabla(&self, firma: &[u8; 4], indice: u32) -> Result<Vec<u8>, Error> {
        let recurso = self.en_bruto();
        con_bufer_creciente(|bufer| llamada::acpi_tabla(recurso, firma, indice, bufer))
    }

    /// Evalúa un objeto del espacio de nombres ACPI. `argumentos` es un
    /// `ValorAcpi` serializado (o `None`); el resultado vuelve serializado igual.
    pub fn acpi_evaluar(&self, ruta: &str, argumentos: Option<&[u8]>) -> Result<Vec<u8>, Error> {
        let recurso = self.en_bruto();
        con_bufer_creciente(|bufer| llamada::acpi_evaluar(recurso, ruta, argumentos, bufer))
    }

    /// Una operación sobre un byte del controlador embebido (recurso `Acpi`).
    pub fn acpi_ec(&self, operacion: u32, direccion: u8, valor: u8, mascara: u8) -> Result<u8, Error> {
        llamada::acpi_ec(self.en_bruto(), operacion, direccion, valor, mascara)
    }

    /// Puertos seguidos, con el mutex `mutex` del controlador embebido libre
    /// (recurso `Acpi`; `puertos`, el de `PuertosEs`).
    pub fn acpi_puertos_con_ec(&self, puertos: &Recurso, mutex: &str, operaciones: &mut [u8]) -> Result<(), Error> {
        llamada::acpi_puertos_con_ec(self.en_bruto(), puertos.en_bruto(), mutex, operaciones)
    }

    /// Las estructuras SMBIOS 3 del equipo (recurso `Acpi`).
    pub fn smbios(&self) -> Result<Vec<u8>, Error> {
        let recurso = self.en_bruto();
        con_bufer_creciente(|bufer| llamada::equipo_smbios(recurso, bufer))
    }

    /// Apaga el equipo. Solo vuelve si falla, y devuelve el error.
    pub fn apagar(&self) -> Error {
        llamada::energia_apagar(self.en_bruto())
    }

    /// Reinicia el equipo. Solo vuelve si falla, y devuelve el error.
    pub fn reiniciar(&self) -> Error {
        llamada::energia_reiniciar(self.en_bruto())
    }

    /// Suspende el equipo; vuelve al reanudar.
    pub fn suspender(&self, peticion: &interfaz::Suspension) -> Result<(), Error> {
        llamada::energia_suspender(self.en_bruto(), peticion)
    }

    /// Fija la política de frecuencia del procesador.
    pub fn frecuencia(&self, politica: &PoliticaFrecuencia) -> Result<(), Error> {
        llamada::energia_frecuencia(self.en_bruto(), politica)
    }

    /// Información de energía.
    pub fn info_energia(&self) -> Result<InfoEnergia, Error> {
        llamada::energia_info(self.en_bruto())
    }

    /// Energía, límites, temperatura y frecuencia del paquete de la CPU `cpu`.
    pub fn medir_energia(&self, cpu: u32) -> Result<interfaz::MedicionEnergia, Error> {
        llamada::energia_medir(self.en_bruto(), cpu)
    }

    /// Fija un límite de potencia del paquete de la CPU `cpu`.
    pub fn limitar_potencia(&self, cpu: u32, limite: &interfaz::LimitePotencia) -> Result<(), Error> {
        llamada::energia_limitar(self.en_bruto(), cpu, limite)
    }

    /// Tiempo que el procesador contó en cada estado de reposo de la CPU `cpu`.
    pub fn residencias_energia(&self, cpu: u32) -> Result<interfaz::ResidenciasEnergia, Error> {
        llamada::energia_residencias(self.en_bruto(), cpu)
    }

    /// Ahorro de energía de los enlaces PCIe: aplica `politica`
    /// (`politica_aspm::*`; `CONSULTAR` solo lee) y llena `destino`.
    pub fn aspm(&self, politica: u32, destino: &mut [interfaz::EnlaceAspm]) -> Result<usize, Error> {
        llamada::energia_aspm(self.en_bruto(), politica, destino)
    }

    /// Hibernación: congela y toma la instantánea (`HibernacionPreparar`).
    pub fn hibernacion_preparar(&self, peticion: &interfaz::PeticionHibernacion) -> Result<interfaz::InfoHibernacion, Error> {
        llamada::hibernacion_preparar(self.en_bruto(), peticion)
    }

    /// Hibernación: lee la imagen desde `desplazamiento`.
    pub fn hibernacion_leer(&self, desplazamiento: u64, destino: &mut [u8]) -> Result<usize, Error> {
        llamada::hibernacion_leer(self.en_bruto(), desplazamiento, destino)
    }

    /// Hibernación: cancela, entra a S4 o apaga (`modo_hibernacion::*`).
    pub fn hibernacion_terminar(&self, modo: u32) -> Result<(), Error> {
        llamada::hibernacion_terminar(self.en_bruto(), modo)
    }

    /// Evento con `senales::ENERGIA`; los eventos se leen con `eventos_energia`.
    pub fn evento_energia(&self) -> Result<Evento, Error> {
        Ok(Evento(envolver(llamada::energia_eventos_obtener(
            self.en_bruto(),
        )?)))
    }

    /// Máscara de `evento_energia` pendientes (y los limpia).
    pub fn eventos_energia(&self) -> Result<u32, Error> {
        llamada::energia_eventos(self.en_bruto())
    }

    /// Mediciones de una CPU.
    pub fn mediciones_cpu(&self, cpu: u32) -> Result<MedicionesCpu, Error> {
        llamada::mediciones_cpu(self.en_bruto(), cpu)
    }

    /// Mediciones del sistema.
    pub fn mediciones_sistema(&self) -> Result<MedicionesSistema, Error> {
        llamada::mediciones_sistema(self.en_bruto())
    }

    /// Enciende, apaga o suelta la grabación de mediciones (`comun::medicion::orden`).
    pub fn medicion_encender(&self, que: u32) -> Result<u32, Error> {
        llamada::medicion_encender(self.en_bruto(), que)
    }

    /// Saca registros de la grabación de una CPU: bytes y registros perdidos.
    pub fn medicion_leer(&self, cpu: u32, destino: &mut [u8]) -> Result<(usize, u64), Error> {
        llamada::medicion_leer(self.en_bruto(), cpu, destino)
    }

    /// Las cuentas del núcleo mientras se graba.
    pub fn medicion_llamadas(&self, destino: &mut [[u64; 2]]) -> Result<usize, Error> {
        llamada::medicion_llamadas(self.en_bruto(), destino)
    }

    /// Contadores de rendimiento de un hilo o CPU.
    pub fn crear_contadores(&self, configuracion: &ConfigContadores) -> Result<Contadores, Error> {
        Ok(Contadores(envolver(llamada::contadores_crear(
            self.en_bruto(),
            configuracion,
        )?)))
    }

    /// Activa puntos de traza del núcleo.
    pub fn traza_controlar(&self, categorias: u64) -> Result<(), Error> {
        llamada::traza_controlar(self.en_bruto(), categorias)
    }

    /// Lee eventos de traza de una CPU; devuelve los bytes escritos.
    pub fn traza_leer(&self, cpu: u32, destino: &mut [u8]) -> Result<usize, Error> {
        llamada::traza_leer(self.en_bruto(), cpu, destino)
    }

    /// Pone, dispara y quita puntos de parada del núcleo en la CPU actual,
    /// sin detener la máquina.
    pub fn depurador_probar(&self) -> Result<PruebaDepurador, Error> {
        llamada::depurador_probar(self.en_bruto())
    }

    /// Conecta este programa como transporte del depurador del núcleo, con el
    /// protocolo `modo` (`modo_depurador::MONITOR` o `GDB`). Pide un recurso
    /// `Depuracion` (o el raíz). Uno solo a la vez: si ya hay otro, `YaExiste`.
    pub fn depuracion_conectar(&self, modo: u32) -> Result<TransporteDepuracion, Error> {
        Ok(TransporteDepuracion(envolver(llamada::depuracion_conectar(self.en_bruto(), modo)?)))
    }

    /// Como `depuracion_conectar`, para un transporte que sale por la red:
    /// solo si el usuario arrancó con la opción `depuracion_red=<clave>` (si
    /// no, `NoEncontrado`, y no se conecta nada). Devuelve el transporte y la
    /// clave, con la que se autentica cada datagrama.
    pub fn depuracion_conectar_red(&self, modo: u32) -> Result<(TransporteDepuracion, Vec<u8>), Error> {
        let mut clave = [0u8; comun::llamadas::MAX_CLAVE_DEPURACION_RED];
        let (manija, largo) = llamada::depuracion_conectar_red(self.en_bruto(), modo, &mut clave)?;
        let transporte = TransporteDepuracion(envolver(manija));
        Ok((transporte, clave[..largo].to_vec()))
    }

    /// Crea una máquina virtual.
    pub fn crear_maquina(&self) -> Result<MaquinaVirtual, Error> {
        Ok(MaquinaVirtual(envolver(llamada::maquina_crear(
            self.en_bruto(),
        )?)))
    }
}

// ---------------------------------------------------------------------------
// Respaldo de la memoria anónima
// ---------------------------------------------------------------------------

impl Respaldo {
    /// Ofrece `ranuras` lugares de una página. Los pedidos se avisan en
    /// `puerto` con un `paquete::RESPALDO` de clave `clave` cuando pasa de no
    /// haber a haberlos: ante cada aviso se llama a `tomar` hasta que entregue
    /// menos de lo que cabe. El proceso queda excluido del respaldo.
    pub fn crear(recurso: &Recurso, puerto: &Puerto, clave: u64, ranuras: u64, prioridad: u32) -> Result<Respaldo, Error> {
        Ok(Respaldo(envolver(llamada::respaldo_crear(
            recurso.en_bruto(),
            puerto.en_bruto(),
            clave,
            ranuras,
            prioridad,
        )?)))
    }

    /// Toma pedidos (`interfaz::respaldo`); el contenido del pedido `i` de
    /// guardar queda en `bufer[i * 4096..]`. Entrega como mucho los que caben
    /// en los dos; 0 si no hay ninguno. Se atienden en orden: una ranura
    /// soltada puede venir otra vez, para guardar, más adelante.
    pub fn tomar(&self, pedidos: &mut [PedidoRespaldo], bufer: &mut [u8]) -> Result<usize, Error> {
        let cantidad = pedidos.len().min(bufer.len() / crate::memoria::TAMANO_PAGINA);
        llamada::respaldo_tomar(self.en_bruto(), &mut pedidos[..cantidad], bufer)
    }

    /// Termina pedidos tomados; la página del resultado `i`, si es de una
    /// carga que salió bien, va en `bufer[i * 4096..]`. Si devuelve error, los
    /// anteriores al que falló ya quedaron terminados.
    pub fn completar(&self, resultados: &[ResultadoRespaldo], bufer: &[u8]) -> Result<(), Error> {
        llamada::respaldo_completar(self.en_bruto(), resultados, bufer)
    }

    /// Cuentas del respaldo.
    pub fn info(&self) -> Result<InfoRespaldo, Error> {
        llamada::respaldo_info(self.en_bruto())
    }

    /// Deja de recibir páginas y pide de vuelta las que tiene. Al terminar se
    /// activa `senales::SENALADO`; mientras tanto se siguen atendiendo pedidos.
    pub fn retirar(&self) -> Result<(), Error> {
        llamada::respaldo_retirar(self.en_bruto())
    }
}

impl Recurso {
    /// Fija la política con que el núcleo saca memoria anónima.
    pub fn respaldo_politica(&self, politica: &PoliticaRespaldo) -> Result<(), Error> {
        llamada::respaldo_politica(self.en_bruto(), politica)
    }

    /// Saca hasta `paginas` páginas frías de un proceso, haya presión o no.
    /// Devuelve cuántas se empezaron a guardar (menos si no cabían más pedidos).
    pub fn respaldo_expulsar_proceso(&self, proceso: &Proceso, paginas: u64) -> Result<u64, Error> {
        llamada::respaldo_expulsar(self.en_bruto(), proceso.en_bruto(), paginas)
    }

    /// Como `respaldo_expulsar_proceso`, de todos los procesos de un grupo.
    pub fn respaldo_expulsar_grupo(&self, grupo: &Grupo, paginas: u64) -> Result<u64, Error> {
        llamada::respaldo_expulsar(self.en_bruto(), grupo.en_bruto(), paginas)
    }

    /// Como `respaldo_expulsar_proceso`, de cualquier proceso.
    pub fn respaldo_expulsar_todos(&self, paginas: u64) -> Result<u64, Error> {
        llamada::respaldo_expulsar(self.en_bruto(), 0, paginas)
    }

    /// Excluye (o vuelve a incluir) a un proceso: sus páginas nunca van a un
    /// respaldo, y las que estén en uno vuelven.
    pub fn respaldo_excluir(&self, proceso: &Proceso, excluir: bool) -> Result<(), Error> {
        llamada::respaldo_excluir(self.en_bruto(), proceso.en_bruto(), excluir)
    }
}

// ---------------------------------------------------------------------------
// Contadores y virtualización
// ---------------------------------------------------------------------------

impl Contadores {
    /// Lee los valores de los contadores.
    pub fn leer(&self, valores: &mut [u64]) -> Result<(), Error> {
        llamada::contadores_leer(self.en_bruto(), valores)
    }

    /// Habilita o detiene los contadores.
    pub fn controlar(&self, habilitar: bool) -> Result<(), Error> {
        llamada::contadores_controlar(self.en_bruto(), habilitar)
    }
}

impl MaquinaVirtual {
    /// Mapea un rango de `memoria` en el espacio del invitado.
    pub fn mapear(
        &self,
        memoria: &Memoria,
        desplazamiento: u64,
        direccion_invitado: u64,
        largo: u64,
        permisos: u32,
    ) -> Result<(), Error> {
        llamada::maquina_mapear(
            self.en_bruto(),
            memoria.en_bruto(),
            desplazamiento,
            direccion_invitado,
            largo,
            permisos,
        )
    }

    /// Quita un rango del espacio del invitado.
    pub fn desmapear(&self, direccion_invitado: u64, largo: u64) -> Result<(), Error> {
        llamada::maquina_desmapear(self.en_bruto(), direccion_invitado, largo)
    }

    /// Atrapa accesos del invitado a un rango y los entrega como paquetes del puerto.
    pub fn trampa(
        &self,
        tipo_trampa: u32,
        direccion: u64,
        largo: u64,
        puerto: &Puerto,
        clave: u64,
    ) -> Result<(), Error> {
        llamada::maquina_trampa(
            self.en_bruto(),
            tipo_trampa,
            direccion,
            largo,
            puerto.en_bruto(),
            clave,
        )
    }

    /// Crea un procesador virtual ligado al hilo que lo crea.
    pub fn crear_procesador(&self, entrada: u64) -> Result<ProcesadorVirtual, Error> {
        Ok(ProcesadorVirtual(envolver(
            llamada::procesador_virtual_crear(self.en_bruto(), entrada)?,
        )))
    }
}

impl ProcesadorVirtual {
    /// Corre el invitado hasta su próxima salida.
    pub fn correr(&self) -> Result<SalidaInvitado, Error> {
        llamada::procesador_virtual_correr(self.en_bruto())
    }

    /// Lee un tipo de estado del procesador virtual.
    pub fn leer_estado(&self, tipo_estado: u32, destino: &mut [u8]) -> Result<(), Error> {
        llamada::procesador_virtual_leer_estado(self.en_bruto(), tipo_estado, destino)
    }

    /// Escribe un tipo de estado del procesador virtual.
    pub fn escribir_estado(&self, tipo_estado: u32, origen: &[u8]) -> Result<(), Error> {
        llamada::procesador_virtual_escribir_estado(self.en_bruto(), tipo_estado, origen)
    }

    /// Inyecta una interrupción en el invitado.
    pub fn interrumpir(&self, vector: u32) -> Result<(), Error> {
        llamada::procesador_virtual_interrumpir(self.en_bruto(), vector)
    }
}
