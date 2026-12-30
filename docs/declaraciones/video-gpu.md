---
id: video-gpu
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/amdgpu/src/gpu/, usuario/controladores/video/amdgpu/src/gfx/v9/, usuario/controladores/video/amdgpu/src/gmc/, usuario/controladores/video/amdgpu/src/sdma/, usuario/controladores/video/amdgpu/src/psp/, usuario/controladores/video/amdgpu/src/smu/, usuario/controladores/video/amdgpu/src/ih/
depende_de: [ctl-video-amdgpu]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-045]
errores: [E-194, E-199, E-200, E-201, E-205, E-206, E-207, E-208, E-209, E-210, E-213, E-214, E-216, E-217, E-467, E-468, E-475]
zonas_protegidas:
  - ruta: usuario/controladores/video/amdgpu/src/gmc/v9/concentrador.rs#programar
    huella: ""
    motivo: "La apertura del sistema debe cubrir siempre la memoria de video entera: por ella lee la pantalla encendida. La página para lo que cae fuera de las aperturas va por su dirección física de video y la de los fallos por la de bus de una página del sistema: cruzarlas cuelga los motores (E-200). Los contextos de clientes van con reintento y el del manejador sin él (E-206)."
  - ruta: usuario/controladores/video/amdgpu/src/gmc/v9/espacios.rs#mapear
    huella: ""
    motivo: "Aislamiento entre clientes: resuelve todas las páginas antes de tocar una tabla, no pisa una ya mapeada y solo devuelve tablas y VMID a la reserva después de confirmar el vaciado de la TLB. Cambiarlo puede dejar a un programa alcanzando memoria de otro."
  - ruta: usuario/controladores/video/amdgpu/src/gmc/v9/espacios.rs#desviar
    huella: ""
    motivo: "Le da página a un acceso que falló: siempre la de descarte del mismo espacio, nunca una compartida, para que un cliente no lea lo que otro escribió fuera de su mapa."
  - ruta: usuario/controladores/video/amdgpu/src/gpu/mod.rs#arrancar
    huella: ""
    motivo: "Orden del arranque: la SMU saca al motor gráfico de GFXOFF antes de tocar sus registros (si no, no contestan), el PSP recibe la TMR antes que cualquier pieza, el RLC arranca antes que el CP, y el cómputo antes que gráficos (E-199)."
  - ruta: usuario/controladores/video/amdgpu/src/gfx/v9/grafico.rs#reiniciar
    huella: ""
    motivo: "Solo reinicia el CP con sus tres partes (CPF, CPC y CPG; sin el CPF las colas quedan trabadas, E-214), el RLC y las tuberías gráficas. Agregar el concentrador de memoria o usar los reinicios de gráfica entera (modos 1 y 2) apaga la pantalla. La cola de cómputo se saca antes de llamarla (E-207) y el microcódigo se carga después (E-209), con los procesadores detenidos otra vez al soltar el reinicio (E-210). El CPF y el CPC tienen el reloj forzado mientras dura (E-216)."
---

# video-gpu

Motor de la gráfica dentro del módulo [ctl-video-amdgpu](ctl-video-amdgpu.md): memoria,
interrupciones, microcódigo y los tres anillos de órdenes (gráficos, cómputo y
copias) de la Radeon integrada (GC 9.3, SDMA 4.1.2, PSP 12, SMU 12).
Los de las demás gráficas están en [video-motores](video-motores.md).
Investigación: [I-052](../investigacion/externa/I-052.md). Vive en modo usuario
([D-021](../decisiones/D-021.md)), sin código de Linux
([D-011](../decisiones/D-011.md)).

Estado al 2026-12-22: en la máquina real arrancan y trabajan los tres motores, y el
dibujo del propio servicio, los trabajos de clientes y los accesos sin mapa salen bien. Gráficos y cómputo volvieron de los
cinco reinicios de la novena corrida, todos al primer intento ([E-216](../errores/E-216.md)). El triángulo de un cliente
faltó en la octava corrida y salió completo en la novena; la causa no se conoce ([E-217](../errores/E-217.md)).

## Qué hace y qué promete

### Archivos
Por bloque de hardware, en `usuario/controladores/video/amdgpu/src/`:
- `gpu/registros.rs`: registros con su bloque y segmento, valores dorados, HDP y
  acceso a búferes.
- `gmc/v9/concentrador.rs`: GFXHUB y MMHUB (aperturas, contextos, vaciado de TLB, fallos).
- `gmc/v9/gart.rs`: memoria del sistema para el VMID 0. `gmc/v9/espacios.rs`: VMID 1 a 15.
- `ih/v4.rs`: anillo IH. `gpu/sucesos.rs`: qué dice cada aviso y qué se hace
  con él. `psp/v12.rs`, `gpu/microcodigo.rs`: carga firmada.
  `smu/v12.rs`: energía, relojes y temperatura. `smu/energia.rs`: lo que se mide en las demás generaciones, sin este motor ([ctl-video-amdgpu](ctl-video-amdgpu.md)).
- `gpu/paquetes.rs`: PM4 y SDMA. `gpu/anillo.rs`: el anillo, común a los tres motores.
- `gfx/v9/grafico.rs` (RLC y CP), `gfx/v9/computo.rs` (MEC), `sdma/v4.rs` (SDMA).
- `gpu/generacion.rs`: `Generacion`, lo que la GART, los espacios, los anillos y los sucesos preguntan al chip. `Renoir` contesta con
  las piezas de aquí; las demás gráficas, con `motor::generacion::General`. Escrito el 2026-12-27, sin compilar ni probar.
- `gpu/volcado.rs`: estado de un motor. `gpu/prueba.rs`: `probar`. `gpu/mod.rs`: `Gpu`.

### Interfaz
- `gart::Gart::iniciar(regs: Rc<dyn Registros>, tabla: Box<dyn Bufer>, descarte: u64)`: `tabla`
  en memoria de video, 8 bytes por página **más una página final** para lo que cae
  fuera de las aperturas; `descarte`, la dirección de bus de una página del sistema para los fallos.
  La base la crea antes que `Gpu`, porque la memoria `Clase::Sistema` la
  necesita. `mapear` recibe direcciones de bus (las que da el dominio de DMA).
  Si `desmapear` falla, esa memoria no se reutiliza.
- `Gpu::iniciar(regs: Rc<dyn Registros>, gart: Rc<Gart>, mem, microcodigo)`. Solo
  es error quedarse sin memoria. Cada etapa guarda su resultado (`etapas`,
  `informe`); si un motor no arranca, `anillo(motor)` da `None` y lo demás sigue.
- `interrupcion()` devuelve `Vec<Evento>`: el servicio reparte los de
  `Pantalla` a quien maneje la pantalla.
- `tomar_fallos(vmid)`: entrega y olvida los fallos de memoria de un espacio, sin
  perder los demás sucesos, que quedan para `interrupcion`.
- `vigilar(ahora_us)`: el servicio la llama cada tanto; recupera un anillo que
  lleve 10 s sin avanzar, con un paso por llamada. `recuperar(motor)` lo hace a pedido.
- `smu::reloj_pantalla(regs, RelojPantalla, khz)` y `smu::pantallas_encendidas`
  no necesitan `Gpu`: sirven aunque el motor gráfico no arranque.
- `dmcub_cargado()`: el PSP dejó cargado el microcódigo de la pantalla;
  arrancarlo es de quien maneja la pantalla.

### Anillos
Cada envío espera al anterior del mismo anillo (el SDMA ya cumple en orden),
descarta cachés viejas, corre el IB en su VMID, vacía cachés, escribe la valla
de 64 bits y avisa por interrupción. En gráficos se carga además el estado de
contexto, para que un cliente no herede el de otro. El IB de copias va alineado
a 32 bytes y mide un múltiplo de 8 palabras. `esperar` que vence devuelve el
error con el volcado del motor; no reinicia nada, porque el plazo es de quien llama.
Toda espera pasa por `Registros::descansar`: gira 30 µs y después duerme ([E-468](../errores/E-468.md)).

### Reloj gráfico (`gpu/ritmo.rs`)
Probado en la máquina real el 2026-12-30: la SMU acepta el mínimo ([E-467](../errores/E-467.md)). Cada anillo suma lo que se le esperó. Si en un cuadro pasa de
1,5 ms, `llevar_ritmo` pide a la SMU un mínimo en proporción, entre los límites que ella da; `aflojar_ritmo` lo baja al pico del último segundo. Si la
SMU se niega, se dice una vez y no se insiste hasta reanudar. Con la medición encendida quedan `grafica.reloj_mhz`, `grafica.tejido_mhz` y
`grafica.minimo_mhz`. Lo que falta: las gráficas de los demás motores no tienen este ajuste.

### Espacios de clientes
Direcciones de 0 a 2^47, páginas de 4 KiB, permisos de lectura, escritura y
ejecución. Un VMID no se vuelve a repartir mientras quede un trabajo suyo. Los
accesos sin mapa o sin permiso no llegan a memoria de nadie y producen un
`FalloMemoria` con dirección, VMID, cliente y permiso. El aparato repite el acceso
hasta tener página: `Espacios::desviar` le da la de descarte de ese mismo espacio y el
trabajo sigue ([E-206](../errores/E-206.md)). Mientras no se le da, el motor está detenido; por eso
`esperar` y el envío a un anillo lleno atienden también los avisos.
Para que el fallo salga con reintento, una entrada vacía nunca va en cero: lleva la marca de página en
las tablas intermedias y la de ejecución en la última ([E-208](../errores/E-208.md)).
Un espacio gasta como mucho la cuarta parte de la reserva de tablas (8 MiB).
Las páginas seguidas y alineadas dicen en su entrada de qué bloque son (hasta 2 MiB, `en_bloques`), y la TLB guarda el bloque en una sola traducción. Antes
de cambiar o quitar solo parte de un bloque se deshace (`Arbol::partir`): si no, la traducción vieja seguiría alcanzando la página quitada. Los búferes de
video de 64 KiB o más se piden alineados para eso ([E-475](../errores/E-475.md); 2026-12-30, compila, sin probar en la máquina real).

### Recuperación
Un paso por llamada, para que el servicio siga contestando ([E-201](../errores/E-201.md)). Gráficos y
cómputo: matar los trabajos en los sombreadores, que no cuenta como paso; si no basta,
reiniciar CP, RLC y tuberías, cargar otra vez el microcódigo, que el reinicio alcanza
([E-209](../errores/E-209.md)), y arrancar; después, repetirlo. Si uno de los dos vuelve y el otro no, se dice y
se intenta una vez más.
`foto` guarda la configuración con los motores trabajando y repone la que el reinicio borró. El cómputo se levanta antes de
arrancar gráficos; si no vuelve, se repite el reinicio completo hasta cuatro veces en el mismo paso: dos en su mismo sitio,
una poniendo la cola con el MEC detenido y una en la tubería siguiente ([E-216](../errores/E-216.md)). Cada intento fallido
espera 250 ms. Si no vuelve de ninguna forma, se reinicia una vez más y el MEC queda detenido, para que no cuelgue a
gráficos; se intenta otra vez en el siguiente reinicio. Lo mismo vale al arrancar. Antes de reiniciar, la cola sale sola, descartando su trabajo o apagada a mano, y se dice cómo. Copias:
detener y arrancar; después, apagar y encender el motor por la SMU y cargarlo otra vez. Un
motor que se cuelga tras los dos pasos se retira y su trabajo pasa al procesador. Con 8
trabajos cumplidos sin colgarse se vuelve a empezar por el primer paso. Reiniciar gráficos reinicia también cómputo, porque
comparten el bloque; antes se saca la cola de cómputo, que sobrevive al reinicio ([E-207](../errores/E-207.md)). Los trabajos perdidos devuelven error al esperarlos.

### Suspender y reanudar
`suspender` detiene los motores, devuelve la TMR y cierra el anillo del PSP.
`reanudar` programa los concentradores, repone las raíces de los espacios vivos
y arranca de nuevo. Cuenta con que la memoria de video se conserva: vale para la
suspensión a memoria, **no para la hibernación**, que exige crear todo otra vez.

## Se toca libremente
Textos, plazos, tamaños de anillo y de reservas, orden de `informe`, y las
pruebas de `prueba.rs`.

## No tocar sin revisar
- `concentrador.rs#programar`: la pantalla lee por la apertura del sistema; cada
  página de descarte va en su espacio de direcciones.
- `espacios.rs#mapear` y `#desviar`: aislamiento entre clientes.
- `mod.rs#arrancar`: orden entre SMU, PSP, RLC, cómputo y gráficos.
- `grafico.rs#reiniciar`: qué bits se reinician sin apagar la pantalla.

## Dónde tener más cuidado
- **GFXOFF queda negado** mientras el servicio vive. Permitirlo exige que ningún
  registro del GC se toque sin despertarlo antes; la gráfica gasta algo más en reposo.
- El PSP puede responder un código distinto de cero en una orden cumplida: se
  anota como aviso, no como error. Decide la prueba del motor.
- Si el PSP no confirma que soltó su memoria, esta no se devuelve al reparto.
- Si el GFXHUB deja de contestar, la GART lo aparta y sigue con el MMHUB, para
  no dejar a la pantalla sin memoria.
- `enviar_directo` es solo para paquetes del manejador: el anillo tiene
  privilegio y puede escribir registros.
- Las piezas `asd`, `ce`, `pfp`, `me`, `mec`, `rlc`, `sdma` y `dmcub` deben venir
  en el paquete de arranque. `ta` (HDCP) no se usa.
- El microcódigo llega en páginas enteras: su largo es el que dice su cabecera y lo que
  sobra son ceros ([E-194](../errores/E-194.md)).
- La cola de cómputo se pone por registros, sin KIQ: alcanza para una cola.

## Pruebas
`gpu::probar(gpu, mem, recuperado)` devuelve nombre y resultado; el servicio la corre a
pedido. No toca la pantalla, recupera el motor que una prueba deje colgado, y guarda para el servicio los
sucesos de pantalla que saque del anillo.
- `arranque: …`: el resultado de cada etapa.
- `medidas de la SMU`: trae la tabla y la temperatura es posible.
- `valor por el anillo`, `valores por IB`: por motor; la segunda manda 600 IB
  para que el anillo dé la vuelta, y comprueba que el último valor es el último.
- `copia de ida y vuelta`: 1 MiB sistema → video → sistema, comparado entero.
- `coherencia de la memoria de video`: órdenes y resultado en memoria de video.
- `interrupciones de los motores`: cada motor avisa al terminar.
- `reparto de espacios`: VMID distintos, agotamiento con error y recuperación.
- `espacio de un cliente`: por motor; escribe donde se le mapeó, no donde ya se
  le quitó, y los accesos sin mapa se informan con VMID y dirección.
- `mapa de solo lectura`: la escritura no llega y el fallo dice que fue escritura.

- `reinicio del motor gráfico`: lo reinicia cinco veces sin nada colgado; gráficos, cómputo y un
  cliente que ya estaba tienen que seguir, y cada motor corre un sombreador de ese cliente. Dice qué dio cada intento.

La recuperación de un motor de verdad colgado no tiene prueba automática: exige colgarlo.
