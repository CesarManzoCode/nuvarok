# 02 · Registro de decisiones

Todas las decisiones de este registro son de César.

### D-001 · Proyecto propio, empezando por kernel y sistema operativo
- **Fecha:** 2026-12-18
- **Decisión:** Haremos nuestro propio todo. Se comienza por el kernel y el sistema operativo.

### D-002 · Nada se empieza sin orden de César
- **Fecha:** 2026-12-18
- **Decisión:** Prohibido comenzar a hacer cualquier cosa sin que César lo diga.

### D-003 · Alcance actual
- **Fecha:** 2026-12-18
- **Decisión:** Por ahora será todo lo de la PC: no programas, simplemente lo que necesita para funcionar, kernel y sistema.

### D-004 · Lenguaje, tipo de kernel y forma de partir
- **Fecha:** 2026-12-18
- **Decisión:** Las preguntas sobre si partir de algo existente, en qué lenguaje y con qué diseño de kernel son irrelevantes para César.

### D-005 · Sin uso ni hardware fijos
- **Fecha:** 2026-12-18
- **Decisión:** Para que lo de César se cumpla se debe cumplir todo; el sistema no se ancla a él.

### D-006 · Nombre y carácter público
- **Fecha:** 2026-12-18
- **Decisión:** Se llama **Nuvarok** y es público.

### D-007 · Cada persona es dueña absoluta de su máquina
- **Fecha:** 2026-12-18

### D-008 · Ancla de seguridad y super sudo
- **Fecha:** 2026-12-18
- **Decisión:** Un ancla de seguridad para el usuario que no sabe lo que toca; el que sí sabe puede liberarse con algo así como un super sudo, con libertad total incluso donde la máquina se puede romper.

### D-009 · Todo lo decide el usuario; lo no decidido es Linux normal
- **Fecha:** 2026-12-18
- **Decisión:** Se utiliza lo de un sistema común, y cuando el usuario quiera venir a hacer lo que sea, puede hacerlo sin ninguna traba. Todo lo decide el usuario, también lo que puede hacer cada programa o agente en su máquina. Lo que no se decida es lo normal en una máquina Linux como cualquiera.

### D-010 · Kernel propio, no fork de Linux
- **Fecha:** 2026-12-18
- **Decisión:** No ser un fork de Linux.

### D-011 · No se copia código de Linux
- **Fecha:** 2026-12-18
- **Decisión:** Como la GPL obliga, no se copia código de Linux.
- **Reemplaza:** traer o copiar de Linux lo que sea difícil.

### D-012 · Arranca en la máquina de César, sin máquina virtual
- **Fecha:** 2026-12-18
- **Decisión:** No empieza en una máquina virtual. Empieza en la máquina de César, y con su máquina corriendo se construye todo lo demás.

### D-013 · Nuvarok reemplaza a Arch por completo
- **Fecha:** 2026-12-18
- **Decisión:** Nuvarok reemplaza por completo a Arch en la máquina de César.

### D-014 · Licencia: solo créditos
- **Fecha:** 2026-12-18
- **Decisión:** Lo único que César quiere de quien use el código de Nuvarok son créditos, nada más.

### D-015 · El sistema incluye todo, también lo gráfico
- **Fecha:** 2026-12-18
- **Decisión:** El sistema incluye todo, también escritorio con ventanas y ratón. Es otro eje del proyecto; César lo explicará más a fondo.

### D-016 · Los programas de Linux corren tal cual
- **Fecha:** 2026-12-18
- **Decisión:** Nuvarok se hace de tal forma que los programas de Linux corran tal cual.

### D-017 · Fácil por sistema, no por casos aislados
- **Fecha:** 2026-12-18
- **Decisión:** El objetivo es hacerlo fácil, pero no haciendo fáciles cosas específicas. Si hay que hacer fácil cada caso por separado, el sistema no funciona. El sistema existe para que todo sea como queremos, no solo casos aislados.

### D-018 · Licencia MIT
- **Fecha:** 2026-12-18
- **Decisión:** Nuvarok usa licencia MIT, porque lo único que César quiere son créditos (D-014).

### D-019 · Eje gráfico: total libertad y total facilidad
- **Fecha:** 2026-12-18
- **Decisión:** La interfaz puede ser desde la mayor mierda posible hasta el escritorio más pesado que hay: total libertad, pero también total facilidad para hacer lo que se quiera. Puede tener una interfaz súper estética como Hyprland en el Arch de César, o una basura que parezca un HTML crudo. Casi nadie elegirá el HTML crudo, pero para que la idea se cumpla debe ser posible.

### D-020 · Personalidades
- **Fecha:** 2026-12-18
- **Decisión:** La base de Nuvarok no se comporta como ningún sistema en particular. Encima, el usuario configura su personalidad: Nuvarok puede ser como Linux, como Windows, como Thalyx o como lo que sea, incluso algo que nunca pensamos. No se trata de que se comporte exactamente como ellos, sino de que sea como ellos: algo como Windows más restrictivo, algo como Linux más libre, algo como Thalyx hecho para IA, etc. El super sudo está por encima de cualquier personalidad.

### D-021 · El kernel no es parte de la ideología
- **Fecha:** 2026-12-18
- **Decisión:** El kernel no nace de la ideología de Nuvarok; existe solo porque el sistema lo necesita. Si para cumplir la ideología hay que quitarle decisiones al kernel, se le quitan. La base solo reparte el hardware; todo lo demás lo deciden las personalidades, y el único límite real es la máquina física.

### D-022 · Solo la personalidad Linux por ahora
- **Fecha:** 2026-12-18
- **Decisión:** Por ahora solo se construye la personalidad Linux. Meter más es demasiado trabajo y por ahora no se necesitan.

### D-023 · Publicación en GitHub por ahora
- **Fecha:** 2026-12-18
- **Decisión:** Nuvarok se publica en GitHub por ahora.

### D-024 · Después: versionador propio
- **Fecha:** 2026-12-18
- **Decisión:** Después se hará un versionador propio, sin absolutamente nada que le imponga nada al usuario más que lo básico para ser un versionador útil. Incluye dónde alojar el código fuera de la máquina: GitHub es la base de todo lo que hace César, y si usa un versionador es para que el código esté en algún lugar.
- **Motivo:** GitHub hace lo que quiere con el historial: deja hashes vivos durante cierto tiempo, no permite borrar el historial de algunas cosas y no permite borrar PRs, solo cerrarlos. Es el código del usuario, no es un tema sensible, y nadie más debería meter la mano en él.

### D-025 · Instalación: pelado o lo básico
- **Fecha:** 2026-12-18
- **Decisión:** El usuario decide. Se le da el sistema pelado en terminal y él hace lo que quiera. Al principio se hace algo tan básico como sea posible, solo para hacerle una pregunta: si quiere que se configure lo básico para empezar a usar, o nada.
  - **Nada:** se le da como se da un sistema pelado como Arch, sin siquiera las particiones hechas.
  - **Lo básico:** se le entrega todo ya hecho, pero aún sin UI y sin nada instalado; solo lo necesario para que le ponga UI si quiere, le instale lo que quiera o lo que sea.

### D-026 · Volver atrás lo decide el usuario
- **Fecha:** 2026-12-18
- **Decisión:** Si algo se rompe, si se puede volver atrás o no también lo decide el usuario. Cuando el usuario ordena destruir algo de forma permanente, se destruye de forma permanente.

### D-027 · Gestor de paquetes: pacman, descargado por la instalación — REEMPLAZADA por D-034
- **Fecha:** 2026-12-18
- **Decisión:** El gestor de paquetes es pacman. La instalación lo descarga; Nuvarok no lo trae incluido.

### D-028 · Varios gestores de paquetes
- **Fecha:** 2026-12-18
- **Decisión:** Se pueden tener varios gestores de paquetes; limitarlo a uno rompería la ideología. Hay una guarda de seguridad que requiere super sudo para pasársela. El usuario sabrá si quiere pelearse con los conflictos de tener dos gestores.

### D-029 · La base solo reparte; se escribe en Rust
- **Fecha:** 2026-12-18
- **Decisión:** El kernel solo reparte los turnos del procesador, la memoria y los aparatos; no decide nada más. Se escribe en Rust, porque evita por sí solo muchos de los errores que más tumban sistemas. Todo se escribe por nosotros, sin copiar código de nadie.

### D-030 · Piezas ya hechas
- **Fecha:** 2026-12-18
- **Decisión:** Encima de la base hay piezas listas (archivos, programas corriendo, permisos, red, pantalla, sonido, usuarios). Cualquier personalidad puede tomar una pieza tal cual, cambiarla o ignorarla y hacer la suya.

### D-031 · La personalidad Linux no ata el diseño
- **Fecha:** 2026-12-18
- **Decisión:** La personalidad Linux se arma con las piezas y les habla a los programas de Linux en su idioma para que corran tal cual. Es la de por defecto. Solo se ata a sí misma a seguir a Linux; nada de Linux entra a la base ni a las piezas generales.

### D-032 · El ancla: como un Linux permisivo tipo Arch
- **Fecha:** 2026-12-18
- **Decisión:** El ancla es más o menos la de un Linux muy permisivo tipo Arch: lo suficiente para que el usuario no rompa la máquina tan fácil, pero permisiva desde la entrada. El super sudo es la llave del dueño, se define al instalar y levanta cualquier protección, incluida la base.

### D-033 · Configuración en texto, documentada para la IA
- **Fecha:** 2026-12-18
- **Decisión:** Todo lo que el usuario decide vive en un solo lugar que puede leer y cambiar cuando quiera, y los cambios se aplican sin reconstruir el sistema. Es de texto, para que se pueda hacer con asistencia de IA fácilmente (con interfaz gráfica sería muy tedioso), y está muy bien documentada, para que la IA sepa bien qué hace cada cosa.

### D-034 · La instalación descarga el gestor elegido
- **Fecha:** 2026-12-18
- **Decisión:** El usuario elige su gestor de paquetes y la instalación descarga el elegido; Nuvarok no trae ninguno incluido. Solo se ofrecen gestores que permitan eso sin imponernos licencias, como pacman.
- **Reemplaza:** D-027.

### D-035 · Construcción en la máquina de César y fallos llevados lo más lejos posible
- **Fecha:** 2026-12-18
- **Decisión:** Mientras Nuvarok no pueda construirse a sí mismo, el código se escribe en Arch y César reinicia desde una memoria USB para probarlo. Cuando algo falla, el sistema lo muestra completo; esto se lleva tan lejos como se pueda, porque es algo que los kernels y sistemas no hacen tan bien y evita arreglar a ciegas.

