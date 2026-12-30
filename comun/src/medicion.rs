//! Formato de la grabación de mediciones: los registros que entrega el núcleo
//! (`MedicionLeer`), las notas de los programas (`MedicionAnotar`) y lo que
//! `inicio` guarda y lee `herramientas/leer-mediciones`. Todo little endian; las
//! estructuras de `comun::llamadas` van tal como están en memoria.
//!
//! # Segmentos
//! Lo guardado va en segmentos de `SEGMENTO` bytes como mucho, y cada uno se lee
//! solo: al borrar los más viejos los demás siguen valiendo. En el disco cada
//! segmento es un archivo de `CARPETA`; en la memoria USB, un lugar de la zona.
//!
//! # Trozos
//! Van uno tras otro desde el principio del segmento, cada uno desde un múltiplo
//! de `ALINEACION`: una `CabeceraTrozo` y su contenido, que son secciones
//! `[tipo u32][largo u32][datos]`. La cadena acaba donde la cabecera no vale, cambia
//! la sesión o la secuencia no crece. Las pilas se definen una sola vez por segmento
//! (`PILAS`) y después se nombran por su número (`CUENTAS`).

/// Palabras de un registro del núcleo.
pub const PALABRAS: usize = 32;
pub const BYTES_REGISTRO: usize = PALABRAS * 8;
/// Palabras antes de las direcciones (o de los bytes): instante, metadatos,
/// proceso, hilo y valor.
pub const CABECERA: usize = 5;
/// Direcciones que caben en un registro.
pub const MAX_CADENA: usize = PALABRAS - CABECERA;
/// Bytes que caben en una nota.
pub const MAX_NOTA: usize = MAX_CADENA * 8;

/// Qué es un registro.
pub mod clase {
    /// La función que corría al tomar la muestra y quién la llamó. hilo y valor
    /// llevan lo que contó el procesador desde la muestra anterior de esa CPU
    /// (`Procesador`).
    pub const MUESTRA: u8 = 1;
    /// Un hilo volvió de dormir: valor = cuánto durmió, en ns; la cadena dice
    /// dónde.
    pub const ESPERA: u8 = 2;
    /// Lo que anotó un programa: hilo = clave, valor y bytes suyos.
    pub const NOTA: u8 = 3;
    /// Un programa cargado: valor = su base; los bytes, su nombre.
    pub const PROGRAMA: u8 = 4;
    /// Una CPU giró esperando un candado del núcleo: valor = ns; la cadena dice
    /// quién lo pedía.
    pub const CANDADO: u8 = 5;
    /// El proceso terminó.
    pub const FIN: u8 = 6;
}

/// Lo que se le pide al núcleo con `MedicionEncender`.
pub mod orden {
    /// Deja de grabar; lo grabado se puede seguir sacando.
    pub const APAGAR: u32 = 0;
    pub const ENCENDER: u32 = 1;
    /// Apagada, devuelve la memoria de lo que quede sin sacar.
    pub const SOLTAR: u32 = 2;
    /// Se acaba de guardar algo en el disco. Desde el primero, si pasan 40 s sin otro la
    /// máquina está parada, aunque el núcleo siga: cae para decir qué espera cada hilo.
    pub const LATIDO: u32 = 3;
    /// No habrá más latidos por ahora.
    pub const SIN_LATIDO: u32 = 4;
}

/// Lo que `sistema` le pide a `inicio`, que es quien graba: `u32` operación y lo suyo.
/// Contesta un texto: vacío, o qué no se pudo.
pub mod grabador {
    /// `u32` 1 encendida o 0 apagada, `u64` bytes que se guardan como mucho; adjunto la
    /// primera vez, si hay instalación, el canal con `archivos`. Al apagarla se guarda lo
    /// último.
    pub const AJUSTAR: u32 = 1;
    /// Guarda lo último y suelta el disco, que se va a desmontar. Sigue midiendo.
    pub const CERRAR: u32 = 2;
    /// Contesta cuál es esta imagen si se arrancó con la opción `medir`; si no, vacío.
    pub const PEDIDA: u32 = 3;
}

/// Opción que agrega el cargador cuando la medición quedó encendida.
pub const OPCION_SEGUIR: &str = "seguir_midiendo";
/// La variable de UEFI con la que se sabe: existe mientras está encendida.
pub const VARIABLE: &str = "NuvarokMidiendo";
pub const VARIABLE_GUID: crate::llamadas::GuidEfi =
    crate::llamadas::GuidEfi::nuevo(0x4e55_5641, 0x524f, 0x4b00, [0x80, 0x00, 0x4d, 0x45, 0x44, 0x49, 0x52, 0x21]);

/// Qué se interrumpió en una muestra.
pub mod modo {
    pub const NUCLEO: u8 = 0;
    pub const USUARIO: u8 = 1;
    /// Código de un huésped (un programa de Linux): solo va su dirección.
    pub const HUESPED: u8 = 2;
}

/// La palabra de metadatos de un registro.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    pub clase: u8,
    pub modo: u8,
    /// Direcciones del núcleo, que van primero.
    pub nucleo: u8,
    /// Direcciones del programa, después de las del núcleo.
    pub usuario: u8,
    pub cpu: u16,
    /// Bytes de una nota o de un nombre.
    pub largo: u16,
}

impl Meta {
    pub const fn palabra(self) -> u64 {
        self.clase as u64
            | (self.modo as u64) << 8
            | (self.nucleo as u64) << 16
            | (self.usuario as u64) << 24
            | (self.cpu as u64) << 32
            | (self.largo as u64) << 48
    }

    pub const fn de(p: u64) -> Meta {
        Meta {
            clase: p as u8,
            modo: (p >> 8) as u8,
            nucleo: (p >> 16) as u8,
            usuario: (p >> 24) as u8,
            cpu: (p >> 32) as u16,
            largo: (p >> 48) as u16,
        }
    }
}

/// Lo que contó una CPU entre dos muestras. Con el hilo y el valor de una
/// muestra, que lo llevan apretado: cada cuenta se queda en su máximo si no cabe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Procesador {
    pub ciclos: u64,
    pub instrucciones: u64,
    /// Lo que no estaba en la caché L2.
    pub fallos_l2: u64,
    /// Direcciones que no estaban en el TLB de datos y hubo que buscar en las tablas.
    pub fallos_tlb: u64,
    /// Saltos mal adivinados.
    pub saltos: u64,
}

impl Procesador {
    pub fn palabras(&self) -> (u64, u64) {
        let (de32, de22, de21) = (|v: u64| v.min((1 << 32) - 1), |v: u64| v.min((1 << 22) - 1), |v: u64| v.min((1 << 21) - 1));
        (
            de22(self.fallos_l2) | de21(self.fallos_tlb) << 22 | de21(self.saltos) << 43,
            de32(self.ciclos) | de32(self.instrucciones) << 32,
        )
    }

    pub fn de(hilo: u64, valor: u64) -> Procesador {
        Procesador {
            ciclos: valor & 0xffff_ffff,
            instrucciones: valor >> 32,
            fallos_l2: hilo & ((1 << 22) - 1),
            fallos_tlb: hilo >> 22 & ((1 << 21) - 1),
            saltos: hilo >> 43,
        }
    }
}

/// Lugares de las cuentas del núcleo (`MedicionLlamadas`): primero las
/// llamadas por su número y después estos.
pub mod cuenta {
    use crate::llamadas::CANTIDAD_LLAMADAS;

    /// Fallos de página de los programas, con lo que esperaron.
    pub const FALLO_USUARIO: usize = CANTIDAD_LLAMADAS;
    /// Fallos de página del núcleo al copiar de un programa o hacia él.
    pub const FALLO_NUCLEO: usize = CANTIDAD_LLAMADAS + 1;
    /// Candados del núcleo que estaban tomados, con lo que se giró.
    pub const CANDADO: usize = CANTIDAD_LLAMADAS + 2;
    /// Vaciados del TLB en otras CPU, con la espera a que acabaran.
    pub const VACIADO_TLB: usize = CANTIDAD_LLAMADAS + 3;
    /// Interrupciones, por vector.
    pub const VECTORES: usize = CANTIDAD_LLAMADAS + 8;
    pub const TOTAL: usize = VECTORES + 256;
}

/// Entre muestra y muestra, en ns. No es un divisor de los periodos del sistema,
/// para no caer siempre en el mismo punto de lo que se repite.
pub const PERIODO_NS: u32 = 1_999_993;

/// Claves de las notas.
pub mod nota {
    /// Una orden a un aparato USB: valor = ns; `u8` operación (0 leer, 1
    /// escribir, 2 vaciar), `u32` aparato, `u64` bloque, `u32` bloques, `u32`
    /// bytes por bloque.
    pub const USB_ORDEN: u32 = 1;
    /// Tabla de lo que atiende un proceso, desde que lee cada petición hasta que
    /// la contesta: lugar = servicio × `OPERACIONES` + operación. El servicio 0
    /// es el propio programa; los demás, los que dice `SERVICIO_NOMBRE`.
    pub const SERVICIO: u32 = 2;
    /// Tabla de las llamadas de Linux (`LINUX_FALLO` = traer memoria).
    pub const LINUX: u32 = 3;
    /// Una llamada de Linux larga que no es de esperar: valor = ns; `u32`
    /// llamada, `u32` proceso de Linux y el programa.
    pub const LINUX_LARGA: u32 = 4;
    /// Un proceso de Linux empieza en este proceso del núcleo: valor = su
    /// número; los bytes, el programa.
    pub const LINUX_PROGRAMA: u32 = 5;
    /// Un cuadro del escritorio: valor = ns hasta quedar a la vista; `Cuadro` y, en
    /// texto, dónde del código se pidió lo que más pesó de lo repintado.
    pub const CUADRO: u32 = 6;
    /// El escritorio lanza un programa; los bytes, su nombre.
    pub const LANZAR: u32 = 7;
    /// Se creó una ventana: valor = su número; los bytes, su título.
    pub const VENTANA: u32 = 8;
    /// La ventana mostró algo por primera vez.
    pub const PRIMER_CUADRO: u32 = 9;
    /// Un momento del uso; los bytes dicen cuál.
    pub const HITO: u32 = 10;
    /// Un contador propio de un servicio: valor = lo que lleva; los bytes, su
    /// nombre.
    pub const CONTADOR: u32 = 11;
    /// Páginas que `archivos` trajo para lo mapeado: valor = ns.
    pub const PAGINADOR: u32 = 12;
    /// Un servicio que corre junto con otros en este proceso: valor = su número
    /// en la tabla `SERVICIO`; los bytes, su nombre.
    pub const SERVICIO_NOMBRE: u32 = 13;
    /// Tabla del reparto del dibujo entre hilos, por proceso: lugar = hilo ×
    /// `reparto::LUGARES` + `reparto::*`.
    pub const REPARTO: u32 = 14;
    /// Tabla de lo que tarda un programa con ventana: lugar = `dibujar::*`.
    pub const DIBUJAR: u32 = 15;
    /// Tabla de lo que el escritorio tarda en recibir cada contenido nuevo: lugar =
    /// número de la ventana módulo 512.
    pub const PRESENTADO: u32 = 16;
    /// Tabla de las partes de cada vuelta del escritorio: lugar = `vuelta::*`.
    pub const VUELTA: u32 = 17;
    /// Una clave de la configuración con la que se ve el escritorio: los bytes,
    /// `clave = valor`. valor = 1 si no es la de fábrica.
    pub const CONFIGURACION: u32 = 18;
    /// Se cerró la ventana de ese número.
    pub const VENTANA_FIN: u32 = 19;

    /// Las que llevan filas de `BYTES_FILA`.
    pub const fn es_tabla(clave: u32) -> bool {
        matches!(clave, SERVICIO | LINUX | REPARTO | DIBUJAR | PRESENTADO | VUELTA)
    }

    /// Las que siguen valiendo hasta que otra igual las cambie: van en cada segmento.
    pub const fn queda(clave: u32) -> bool {
        matches!(clave, LINUX_PROGRAMA | VENTANA | SERVICIO_NOMBRE | CONFIGURACION)
    }
}

/// Lo que se cuenta de cada hilo que dibuja (`nota::REPARTO`).
pub mod reparto {
    /// Lo que estuvo pintando en un encargo.
    pub const TRABAJA: usize = 0;
    /// De que se repartió a que empezó.
    pub const TARDA: usize = 1;
    /// El que reparte: lo que esperó a los demás al terminar lo suyo.
    pub const ESPERA: usize = 2;
    /// Las tiras que hizo: el total no son ns, son tiras.
    pub const TIRAS: usize = 3;
    pub const LUGARES: usize = 4;
    /// El que reparte es el 0.
    pub const HILOS: usize = 16;
}

/// Lo que se cuenta de un programa con ventana (`nota::DIBUJAR`).
pub mod dibujar {
    /// Del último suceso que leyó a que entrega el contenido.
    pub const DIBUJA: usize = 0;
    /// Lo que tarda el escritorio en tomárselo.
    pub const ENTREGA: usize = 1;
    pub const TOTAL: usize = 2;
    pub const NOMBRES: [&str; TOTAL] = ["dibujar su ventana", "entregarla al escritorio"];
}

/// Las partes de una vuelta del escritorio (`nota::VUELTA`).
pub mod vuelta {
    pub const ENTRADA: usize = 0;
    pub const CONFIGURACION: usize = 1;
    pub const CONSOLAS: usize = 2;
    pub const PANTALLAS: usize = 3;
    pub const MANDO: usize = 4;
    pub const BARRAS: usize = 5;
    pub const EFECTOS: usize = 6;
    pub const PANELES: usize = 7;
    pub const ADORNOS: usize = 8;
    pub const CUADRO: usize = 9;
    pub const AVISOS: usize = 10;
    pub const TOTAL: usize = 11;
    pub const NOMBRES: [&str; TOTAL] = [
        "teclado y ratón",
        "configuración",
        "consolas",
        "monitores",
        "mando y órdenes",
        "barras y widgets",
        "efectos y puntero",
        "paneles y menús",
        "títulos de ventana",
        "cuadro",
        "avisar a los programas",
    ];
}

/// En qué se va un cuadro, de principio a fin, por el reloj.
pub mod parte {
    /// Mover lo que se anima.
    pub const ANIMAR: usize = 0;
    /// Reunir lo que hay que dibujar y ver qué desenfoques cambian.
    pub const PREPARAR: usize = 1;
    pub const DESENFOCAR: usize = 2;
    /// Ventanas que se pintan aparte para girarlas, escalarlas o deformarlas.
    pub const APARTES: usize = 3;
    pub const PINTAR: usize = 4;
    /// Lupa, filtro de color y programa de pantalla.
    pub const REMATAR: usize = 5;
    pub const COPIAR: usize = 6;
    /// Esperar a que entre en el monitor.
    pub const MOSTRAR: usize = 7;
    pub const TOTAL: usize = 8;
    pub const NOMBRES: [&str; TOTAL] = [
        "animar",
        "preparar",
        "desenfocar",
        "ventanas aparte",
        "pintar",
        "rematar",
        "copiar a la pantalla",
        "esperar al monitor",
    ];
}

/// Qué se pinta, sumado entre todos los hilos.
pub mod pintado {
    pub const FONDO: usize = 0;
    /// Poner lo ya desenfocado detrás de algo.
    pub const DETRAS: usize = 1;
    pub const SOMBRAS: usize = 2;
    pub const BORDES: usize = 3;
    pub const RESPLANDOR: usize = 4;
    pub const VENTANAS: usize = 5;
    /// Capas de debajo de las ventanas: los widgets.
    pub const WIDGETS: usize = 6;
    pub const BARRAS: usize = 7;
    /// Capas de encima: menús, avisos y bloqueo.
    pub const PANELES: usize = 8;
    pub const HIJAS: usize = 9;
    pub const OSCURECER: usize = 10;
    pub const PUNTERO: usize = 11;
    pub const TOTAL: usize = 12;
    pub const NOMBRES: [&str; TOTAL] = [
        "fondo",
        "desenfoque puesto detrás",
        "sombras",
        "bordes",
        "resplandor",
        "contenido de ventanas",
        "widgets",
        "barras",
        "menús, avisos y bloqueo",
        "ventanas hijas",
        "oscurecer",
        "puntero",
    ];
}

/// Qué estaba pasando en un cuadro (`Cuadro::pasaba`).
pub mod pasaba {
    pub const ANIMACION: u32 = 1;
    pub const MOVER: u32 = 2;
    pub const ESTIRAR: u32 = 4;
    pub const ESPACIO: u32 = 8;
    pub const EFECTOS: u32 = 16;
    pub const BARRAS: u32 = 32;
    pub const MENU: u32 = 64;
    pub const PROGRAMA: u32 = 128;
    pub const ENTRADA: u32 = 256;
    /// Cuando entró el cuadro anterior ya había algo nuevo por mostrar: lo que haya de
    /// más entre los dos son cuadros perdidos.
    pub const SEGUIDO: u32 = 512;
    pub const NOMBRES: [&str; 9] = [
        "animación de ventanas",
        "mover una ventana",
        "estirar una ventana",
        "cambio de espacio",
        "efectos",
        "barras o widgets",
        "menú abierto",
        "un programa dibujó",
        "teclado o ratón",
    ];
}

/// Un cuadro del escritorio (`nota::CUADRO`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cuadro {
    /// ns de cada `parte`.
    pub partes: [u32; parte::TOTAL],
    /// ns de cada `pintado`.
    pub pintado: [u32; pintado::TOTAL],
    /// Puntos repintados y los que tiene la pantalla.
    pub puntos: u32,
    pub pantalla: u32,
    /// ns que se esperó a los demás hilos.
    pub espera: u32,
    /// Del suceso de teclado o ratón más viejo que se ve en él a que quedó a la vista
    /// (0 = no había).
    pub respuesta: u32,
    /// Lo mismo desde que un programa entregó contenido.
    pub de_programa: u32,
    /// Desde que quedó a la vista el anterior.
    pub desde_anterior: u32,
    /// ns entre dos cuadros del monitor.
    pub periodo: u32,
    /// Bits de `pasaba`.
    pub pasaba: u32,
    pub monitor: u16,
    /// Rectángulos repintados.
    pub zonas: u16,
    pub ventanas: u16,
    pub desenfoques: u16,
}

impl Cuadro {
    const PALABRAS: usize = parte::TOTAL + pintado::TOTAL + 8 + 2;
    pub const BYTES: usize = Self::PALABRAS * 4;

    pub fn en_bytes(&self) -> [u8; Self::BYTES] {
        let dos = |a: u16, b: u16| u32::from(a) | u32::from(b) << 16;
        let sueltas = [
            self.puntos,
            self.pantalla,
            self.espera,
            self.respuesta,
            self.de_programa,
            self.desde_anterior,
            self.periodo,
            self.pasaba,
            dos(self.monitor, self.zonas),
            dos(self.ventanas, self.desenfoques),
        ];
        let mut b = [0u8; Self::BYTES];
        let todas = self.partes.iter().chain(&self.pintado).chain(&sueltas);
        for (lugar, v) in b.chunks_exact_mut(4).zip(todas) {
            lugar.copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    pub fn de(b: &[u8]) -> Option<Cuadro> {
        let mut p = [0u32; Self::PALABRAS];
        for (v, b) in p.iter_mut().zip(b.get(..Self::BYTES)?.chunks_exact(4)) {
            *v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        let (partes, resto) = p.split_first_chunk()?;
        let (pintado, s) = resto.split_first_chunk()?;
        Some(Cuadro {
            partes: *partes,
            pintado: *pintado,
            puntos: s[0],
            pantalla: s[1],
            espera: s[2],
            respuesta: s[3],
            de_programa: s[4],
            desde_anterior: s[5],
            periodo: s[6],
            pasaba: s[7],
            monitor: s[8] as u16,
            zonas: (s[8] >> 16) as u16,
            ventanas: s[9] as u16,
            desenfoques: (s[9] >> 16) as u16,
        })
    }
}

/// Lugares de cada servicio en la tabla `nota::SERVICIO`; en el último van las
/// operaciones que no caben.
pub const OPERACIONES: usize = 128;
/// Servicios distintos que se separan en un proceso.
pub const SERVICIOS: usize = 8;

/// Lugar de `nota::LINUX` para lo que tarda en traerse la memoria.
pub const LINUX_FALLO: usize = 511;

/// Una fila de una nota de tabla: `u16` lugar, `u32` cuántas, `u64` ns en
/// total, `u64` la más larga.
pub const BYTES_FILA: usize = 22;

/// Dónde empieza y cuánto mide, en MiB, la zona dentro de la partición
/// NUVAROK-PRUEBAS.
pub const ZONA_DESDE_MIB: u64 = 64;
pub const ZONA_MIB: u64 = 168;

/// Lo último que hizo cada CPU, en memoria que sobrevive a un reinicio en caliente: si la
/// máquina se para entera, ahí queda dónde.
///
/// Una cabecera de `CABECERA` bytes con palabras de 64 bits (`FIRMA`, versión, eventos por
/// CPU, frecuencia del TSC, dirección virtual del núcleo, y el TSC y los ns monotónicos de
/// un mismo instante) y un anillo por CPU, cada `POR_CPU` bytes. Un evento son cuatro
/// palabras: secuencia + 1 (0 = nada), TSC, metadatos y dato (`nucleo/medicion/traza.rs`).
pub mod caja {
    pub const FIRMA: u64 = u64::from_le_bytes(*b"NVKCAJA1");
    pub const VERSION: u64 = 1;
    /// Al final de la región persistente.
    pub const BYTES: usize = 1 << 20;
    pub const CABECERA: usize = 4096;
    pub const EVENTOS: usize = 2048;
    pub const BYTES_EVENTO: usize = 32;
    pub const POR_CPU: usize = EVENTOS * BYTES_EVENTO;
    /// Las CPU que caben.
    pub const CPUS: usize = (BYTES - CABECERA) / POR_CPU;

    /// Lugares de la cabecera.
    pub const EN_VERSION: usize = 1;
    pub const EN_EVENTOS: usize = 2;
    pub const EN_FRECUENCIA: usize = 3;
    pub const EN_NUCLEO: usize = 4;
    pub const EN_TSC: usize = 5;
    pub const EN_NS: usize = 6;

    /// Lo que se guarda en el disco (`parada-<segundos>.caja`, en `CARPETA`): esta firma y
    /// tres partes, cada una con su largo (`u64`) delante: el registro del núcleo, la caja
    /// y el volcado del fallo. La que falte mide 0.
    pub const FIRMA_ARCHIVO: [u8; 8] = *b"NVKPARAD";
    pub const PREFIJO: &str = "parada-";
    pub const EXTENSION: &str = ".caja";
}

/// Bytes de un segmento, como mucho.
pub const SEGMENTO: u64 = 8 << 20;
/// Dónde van en el disco; el nombre es un número que siempre crece y esa extensión.
pub const CARPETA: &str = "/sistema/mediciones";
pub const EXTENSION: &str = ".medicion";

pub const ALINEACION: usize = 4096;
pub const FIRMA: [u8; 8] = *b"NVKMEDIR";
pub const VERSION: u32 = 2;

pub mod seccion {
    /// `i64` hora de pared en ns, `i64` instante monotónico, `u32` CPU, `u32`
    /// periodo de las muestras en ns, y por cada ejecutable del paquete: `u64`
    /// huella (de sus páginas enteras), `u8` largo del nombre y el nombre.
    pub const SESION: u32 = 1;
    /// `i64` desde, `i64` hasta, `u64` registros perdidos y `u64` pilas que no
    /// cupieron, desde que se encendió; `MedicionesSistema` y una `MedicionesCpu`
    /// por CPU.
    pub const VENTANA: u32 = 2;
    /// `u32` número, `u8` clase, `u8` modo, `u8` direcciones del núcleo, `u8` del
    /// programa, `u64` proceso y las direcciones.
    pub const PILAS: u32 = 3;
    /// `u32` pila, `u32` cuántas y cinco `u64`: de una muestra, los campos de
    /// `Procesador`; de lo demás, ns en total y la más larga.
    pub const CUENTAS: u32 = 4;
    /// `i64` instante, `u64` proceso, `u32` clave, `u32` largo, `u64` valor y
    /// los bytes.
    pub const NOTAS: u32 = 5;
    /// `u64` proceso, `u64` base, `u32` largo y el nombre. El proceso 0 es el
    /// núcleo.
    pub const PROGRAMAS: u32 = 6;
    /// Las cuentas del núcleo (`cuenta`), acumuladas: `u32` lugar, `u64`
    /// cuántas, `u64` ns en total (con lo que durmieron).
    pub const LLAMADAS: u32 = 7;
    /// El árbol de estadísticas del núcleo, en texto: una línea `ruta valor`
    /// por nodo.
    pub const ESTADISTICAS: u32 = 8;
    /// Dónde se guarda esto: `u32` aparato USB, `u64` primer bloque, `u64`
    /// bloques. Las órdenes USB ahí son de la propia medición.
    pub const ZONA: u32 = 9;
    /// Como `NOTAS`: las de segmentos anteriores que siguen valiendo (`nota::queda`).
    pub const FIJAS: u32 = 10;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CabeceraTrozo {
    pub secuencia: u32,
    /// Igual en todos los trozos desde que se enciende hasta que se apaga.
    pub sesion: u64,
    pub largo: u64,
    pub suma: u64,
}

impl CabeceraTrozo {
    pub const BYTES: usize = 40;

    pub fn en_bytes(&self) -> [u8; Self::BYTES] {
        let mut b = [0u8; Self::BYTES];
        b[..8].copy_from_slice(&FIRMA);
        b[8..12].copy_from_slice(&VERSION.to_le_bytes());
        b[12..16].copy_from_slice(&self.secuencia.to_le_bytes());
        b[16..24].copy_from_slice(&self.sesion.to_le_bytes());
        b[24..32].copy_from_slice(&self.largo.to_le_bytes());
        b[32..40].copy_from_slice(&self.suma.to_le_bytes());
        b
    }

    /// `None` si ahí no empieza un trozo.
    pub fn de(b: &[u8]) -> Option<CabeceraTrozo> {
        let u64_en = |i: usize| b.get(i..i + 8).and_then(|t| t.try_into().ok()).map(u64::from_le_bytes);
        let u32_en = |i: usize| b.get(i..i + 4).and_then(|t| t.try_into().ok()).map(u32::from_le_bytes);
        if b.get(..8)? != FIRMA || u32_en(8)? != VERSION {
            return None;
        }
        Some(CabeceraTrozo { secuencia: u32_en(12)?, sesion: u64_en(16)?, largo: u64_en(24)?, suma: u64_en(32)? })
    }

    /// Bytes que ocupa el trozo entero en la zona.
    pub fn ocupa(&self) -> u64 {
        self.largo.saturating_add(Self::BYTES as u64).checked_next_multiple_of(ALINEACION as u64).unwrap_or(u64::MAX)
    }
}

pub const SUMA_INICIAL: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a de 64 bits; se encadena pasando la anterior.
pub fn sumar(mut suma: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        suma = (suma ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    suma
}
