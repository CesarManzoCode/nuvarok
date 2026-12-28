---
id: soundwire
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/soundwire
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# soundwire

## Qué hace y qué promete

El bus SoundWire (1.x y 2.x) para un controlador de audio con maestro dentro.
`Maestro` es lo que hace el silicio; hay dos: `cadence` (IP Cadence de Intel) y
`amd` (ACP de AMD). `bus::Bus` pone lo común: enumera, entrega cada periférico
como `AparatoSoundWire`, atiende alertas (conexión y desconexión incluidas),
abre, inicia, detiene y cierra flujos repartiendo columnas de la trama (abrir uno
no mueve a los que suenan), para el reloj al dormir y lo devuelve al despertar.
`puerto` programa el puerto de datos de un periférico y `sdca` da el
direccionamiento y el acceso de los controles SDCA.

La tarjeta pone lo propio de la plataforma (encender el enlace, DMA), llama a
`Bus::atender` desde su interrupción o su sondeo y entrega los periféricos con
`hijo_soundwire`. `PuertoSoundWire.puerto` sale en 0: cada códec elige su puerto
de datos. Un periférico al que su códec reinicia vuelve a enumerarse y recupera
su número sin contarse como desconexión.

Fuentes y datos: [I-111](../investigacion/externa/I-111.md).

## Se toca libremente
Textos del diario y plazos.

## No tocar sin revisar
Sin zonas protegidas todavía: nada se probó en un equipo con SoundWire.

## Dónde tener más cuidado
El reparto de columnas y los parámetros de transporte (`bus`), y la parada de
reloj: un periférico que no se prepara deja el bus sin despertar bien.

## Lo que falta
- Varios carriles de datos (SoundWire 2.1): se usa siempre el carril 0.
- Bancos con frecuencias de reloj distintas: un solo reloj de bus, el de arranque.
- Un flujo repartido entre enlaces (agregación): cada flujo va por un enlace.
- En AMD, las revisiones de ACP que no se reconocen contestan `NoSoportado`.

## Pruebas
No tiene. Sin compilar ni probar: la máquina de César no tiene SoundWire.
