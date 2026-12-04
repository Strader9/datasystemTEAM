export const request = (...args) => fetch(...args)
export const closeTerminal = body => navigator.sendBeacon('/terminal',new Blob([body],{type:'application/json'}))
